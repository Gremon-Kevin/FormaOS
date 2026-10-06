//! socket 子系统:POSIX socket(BSD 号)= 记录队列端口 + 元数据。
//!
//! 设计(spec 网络模块 M2/M3):
//!   · socket 对象的本体是**一个记录队列端口**(ipc_port,唯一 IPC 原语):
//!     收到的报文作为 DATA 记录入队,记录 = [28B 源 NetAddr][payload]。
//!     阻塞 recv 复用 ipc_wait(port 唤醒机制),poll 复用 port_has_message。
//!   · fd(CapObject::Socket)只是端口 + 元数据的另一张写法——
//!     fd = port right 的 POSIX 外观(macOS fileport 同构)。
//!   · loopback(v4 127/8、v6 ::1)数据面在内核直达:send 按目标查 UDP
//!     绑定表,记录直接入目标 socket 的 rx 端口;其余目标经 netstack
//!     (net0-req 环)。
//!
//! 地址抽象(v4/v6 双栈):
//!   NetAddr { family, port(主机序), addr[16] }——v4 存 family=AF_INET、
//!   addr 高 12B 零 + 低 4B v4;v6 存 family=AF_INET6、addr 16B。
//!   用户态 sockaddr_in(16B)/sockaddr_in6(28B)按 Linux ABI 解析/构造。
//!   内核↔netstack 环记录统一用 28B:v4 以 v4-mapped(::ffff:a.b.c.d)
//!   表达,family=AF_INET6。

use crate::ipc_port;
use crate::sync::SpinLock;
use alloc::vec;
use alloc::vec::Vec;

pub const AF_UNIX: u16 = 1;
pub const AF_INET: u16 = 2;
pub const AF_INET6: u16 = 10;
pub const SOCK_STREAM: u16 = 1;
pub const SOCK_DGRAM: u16 = 2;

pub const INADDR_ANY: u32 = 0;
pub const LOOPBACK: u32 = 0x7F00_0001; // 127.0.0.1(主机序)

const EPHEMERAL_MIN: u16 = 49152;

/// 内核统一地址(v4/v6)。addr: v4 → 低 4B(其余零);v6 → 全 16B。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NetAddr {
    pub family: u16,
    pub port: u16, // 主机序
    pub addr: [u8; 16],
}

impl NetAddr {
    pub fn v4(ip: u32, port: u16) -> Self {
        let mut addr = [0u8; 16];
        let b = ip.to_be_bytes();
        addr[12..16].copy_from_slice(&b);
        NetAddr { family: AF_INET, port, addr }
    }
    pub fn v6(addr: [u8; 16], port: u16) -> Self {
        NetAddr { family: AF_INET6, port, addr }
    }
    pub fn is_loopback(&self) -> bool {
        match self.family {
            AF_INET => self.addr[12] == 127,
            AF_INET6 => self.addr[..15].iter().all(|&b| b == 0) && self.addr[15] == 1,
            _ => false,
        }
    }
}

/// 内核侧 socket 槽位。
pub struct Socket {
    pub domain: u16,
    pub sock_type: u16,
    pub refs: u32,
    pub rx_port: u32, // 记录队列:入队记录 = [28B src NetAddr][payload]
    pub local: Option<NetAddr>,
    pub peer: Option<NetAddr>,
    pub bound: Option<NetAddr>,
    pub shutdown_flags: u8, // bit0=shutdown rd, bit1=shutdown wr
    pub used: bool,
}

static SOCKETS: SpinLock<Vec<Option<Socket>>> = SpinLock::new(Vec::new());
/// UDP 绑定表:(地址, socket 槽位)。
static UDP_BINDS: SpinLock<Vec<(NetAddr, u32)>> = SpinLock::new(Vec::new());
static EPHEMERAL: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(EPHEMERAL_MIN);

fn alloc_slot() -> Option<usize> {
    let mut g = SOCKETS.lock();
    for (i, s) in g.iter().enumerate() {
        if s.is_none() {
            return Some(i);
        }
    }
    if g.len() < 4096 {
        g.push(None);
        Some(g.len() - 1)
    } else {
        None
    }
}

/// socket():创建对象 + rx 记录端口。返回槽位号(fd 的 CapObject::Socket 值)。
pub fn socket_create(domain: u16, sock_type: u16) -> Option<usize> {
    if domain != AF_INET && domain != AF_INET6 {
        return None;
    }
    if sock_type != SOCK_DGRAM && sock_type != SOCK_STREAM {
        return None;
    }
    let slot = alloc_slot()?;
    let rx_port = ipc_port::port_create()?;
    *SOCKETS.lock().get_mut(slot)? = Some(Socket {
        domain,
        sock_type,
        refs: 1,
        rx_port,
        local: None,
        peer: None,
        bound: None,
        shutdown_flags: 0,
        used: true,
    });
    Some(slot)
}

pub fn socket_addref(slot: u32) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.refs += 1;
    }
}

pub fn socket_close(slot: u32) {
    // 先解除 UDP 绑定(独立锁,避免与 SOCKETS 嵌套)
    UDP_BINDS.lock().retain(|(a, s)| *s != slot);
    let dead = {
        let mut g = SOCKETS.lock();
        let Some(Some(s)) = g.get_mut(slot as usize) else { return };
        s.refs -= 1;
        if s.refs == 0 {
            s.used = false;
            true
        } else {
            false
        }
    };
    if dead {
        let port = { SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).map(|s| s.rx_port) };
        if let Some(p) = port {
            ipc_port::port_close_recv(p);
            ipc_port::port_close_send(p);
        }
        SOCKETS.lock()[slot as usize] = None;
    }
}

/// shutdown(fd, how):bit0=读 bit1=写。
pub fn socket_shutdown(slot: u32, how: i32) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        if how == 0 {
            s.shutdown_flags |= 1;
        } else if how == 1 {
            s.shutdown_flags |= 2;
        } else {
            s.shutdown_flags |= 3;
        }
    }
}

// ---- sockaddr 解析/构造(v4 16B 与 v6 28B,Linux ABI) ----

/// 解析 sockaddr_in(16B)/sockaddr_in6(28B)→ NetAddr(port 主机序)。
pub fn parse_sockaddr(raw: &[u8]) -> Option<NetAddr> {
    if raw.len() < 8 {
        return None;
    }
    let family = u16::from_le_bytes([raw[0], raw[1]]);
    let port = u16::from_be_bytes([raw[2], raw[3]]);
    match family {
        AF_INET => {
            let ip = [raw[4], raw[5], raw[6], raw[7]];
            let mut addr = [0u8; 16];
            addr[12..16].copy_from_slice(&ip);
            Some(NetAddr { family: AF_INET, port, addr })
        }
        AF_INET6 => {
            if raw.len() < 28 {
                return None;
            }
            let mut addr = [0u8; 16];
            addr.copy_from_slice(&raw[8..24]);
            Some(NetAddr { family: AF_INET6, port, addr })
        }
        _ => None,
    }
}

/// NetAddr → 用户 sockaddr(v4→16B sockaddr_in;v6→28B sockaddr_in6)。
/// 返回 (字节, 实际长度)。
pub fn make_sockaddr(a: &NetAddr) -> (Vec<u8>, u32) {
    if a.family == AF_INET {
        let ip = &a.addr[12..16];
        let mut out = vec![0u8; 16];
        out[0..2].copy_from_slice(&AF_INET.to_le_bytes());
        out[2..4].copy_from_slice(&a.port.to_be_bytes());
        out[4..8].copy_from_slice(ip);
        (out, 16)
    } else {
        let mut out = vec![0u8; 28];
        out[0..2].copy_from_slice(&AF_INET6.to_le_bytes());
        out[2..4].copy_from_slice(&a.port.to_be_bytes());
        out[8..24].copy_from_slice(&a.addr);
        (out, 28)
    }
}

pub fn socket_set_local(slot: u32, local: NetAddr) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.local = Some(local);
    }
}

/// 内部记录用 28B 地址编码(family LE、port LE 主机序、addr 16B)——
/// 内核 ↔ netstack 环记录与内核 loopback 记录统一此格式。
fn addr_internal(a: &NetAddr) -> [u8; 28] {
    let mut out = [0u8; 28];
    out[0..2].copy_from_slice(&a.family.to_le_bytes());
    out[2..4].copy_from_slice(&a.port.to_le_bytes());
    out[4..20].copy_from_slice(&a.addr);
    out
}

fn addr_from_internal(raw: &[u8]) -> Option<NetAddr> {
    if raw.len() < 28 {
        return None;
    }
    let family = u16::from_le_bytes([raw[0], raw[1]]);
    let port = u16::from_le_bytes([raw[2], raw[3]]);
    let mut addr = [0u8; 16];
    addr.copy_from_slice(&raw[4..20]);
    Some(NetAddr { family, port, addr })
}

pub fn socket_set_peer(slot: u32, peer: NetAddr) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.peer = Some(peer);
        s.bound = Some(peer);
    }
}

pub fn socket_set_bound(slot: u32, bound: NetAddr) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.bound = Some(bound);
        s.local = Some(bound);
    }
}

pub fn socket_local(slot: u32) -> Option<NetAddr> {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).and_then(|s| s.local)
}

pub fn socket_peer(slot: u32) -> Option<NetAddr> {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).and_then(|s| s.peer)
}

pub fn socket_kind(slot: u32) -> Option<(u16, u16)> {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).map(|s| (s.domain, s.sock_type))
}

pub fn socket_shutdown_flags(slot: u32) -> u8 {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).map(|s| s.shutdown_flags).unwrap_or(3)
}

pub fn socket_rx_port(slot: u32) -> Option<u32> {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).map(|s| s.rx_port)
}

/// UDP 隐式绑定:分配临时端口并登记(v4 双栈语义:addr = :: 或 v4)。
pub fn socket_implicit_bind(slot: u32, any: NetAddr) -> Option<u16> {
    let mut found: Option<u16> = None;
    {
        let mut binds = UDP_BINDS.lock();
        for _ in 0..0x4000 {
            let p = EPHEMERAL.fetch_add(1, core::sync::atomic::Ordering::AcqRel).wrapping_add(1);
            let p = if p < EPHEMERAL_MIN { EPHEMERAL_MIN | (p & 0xF) } else { p };
            if binds.iter().any(|(a, _)| a.port == p) {
                continue;
            }
            let mut na = any;
            na.port = p;
            binds.push((na, slot));
            found = Some(p);
            break;
        }
    }
    let p = found?;
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.bound = Some(NetAddr { family: any.family, port: p, addr: any.addr });
        s.local = Some(NetAddr { family: any.family, port: p, addr: any.addr });
    }
    Some(p)
}

/// 显式 bind() 后回写 socket 元数据(不设置则发送路径会走隐式绑定,
/// 以临时端口发出——与 bind announce 的端口错位,回包 demux 失败)。
fn bind_set_local(slot: u32, a: NetAddr) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.bound = Some(a);
        s.local = Some(a);
    }
}

/// bind():登记 UDP 绑定表。端口冲突 EADDRINUSE。
/// 非 loopback 绑定向 netstack 推 bind announce([4B type=1][28B local])。
pub fn udp_bind(slot: u32, a: NetAddr) -> Result<(), i32> {
    {
        let binds = UDP_BINDS.lock();
        if binds.iter().any(|(b, _)| b.port == a.port && (*b == a || b.addr == [0u8; 16] || (b.family == AF_INET && b.addr[12..16] == [0, 0, 0, 0]))) {
            return Err(crate::syscall::EADDRINUSE);
        }
    }
    let announce = {
        let mut binds = UDP_BINDS.lock();
        binds.push((a, slot));
        // netstack 只关心对外可达的绑定(非 127/8、非 ::1)
        let external = !(a.is_loopback());
        if external {
            let mut rec = Vec::with_capacity(32);
            rec.extend_from_slice(&1u32.to_le_bytes());
            rec.extend_from_slice(&addr_internal(&a));
            Some(rec)
        } else {
            None
        }
    };
    bind_set_local(slot, a);
    if let Some(rec) = announce {
        crate::virtio_net::req_ring_push(&rec);
    }
    Ok(())
}

/// UDP 发送路由:loopback 目标走内核直达;其余目标经 netstack(req 环)。
pub fn udp_send(src_slot: u32, dst: NetAddr, payload: &[u8]) -> Result<(), i32> {
    if payload.len() + 28 > ipc_port::PORT_MSG_MAX {
        return Err(crate::syscall::EMSGSIZE);
    }
    // 源地址:发送方的绑定(未绑定时隐式绑定临时端口)
    let src = {
        let g = SOCKETS.lock();
        let s = g.get(src_slot as usize).and_then(|s| s.as_ref()).ok_or(crate::syscall::EBADF)?;
        match s.bound {
            Some(a) => a,
            None => {
                drop(g);
                let any = if dst.family == AF_INET6 {
                    NetAddr { family: AF_INET6, port: 0, addr: [0; 16] }
                } else {
                    NetAddr { family: AF_INET, port: 0, addr: [0; 16] }
                };
                let p = socket_implicit_bind(src_slot, any).ok_or(crate::syscall::EADDRINUSE)?;
                NetAddr { family: any.family, port: p, addr: any.addr }
            }
        }
    };
    // loopback(v4 127/8、v6 ::1)直达
    let loopback = (dst.family == AF_INET && dst.addr[12] == 127)
        || (dst.family == AF_INET6 && dst.addr[..15].iter().all(|&b| b == 0) && dst.addr[15] == 1);
    if loopback {
        let target = {
            let binds = UDP_BINDS.lock();
            binds
                .iter()
                .find(|(a, _)| a.port == dst.port && (*a == dst || a.addr == [0u8; 16]))
                .map(|(_, slot)| *slot)
        };
        let Some(tslot) = target else {
            return Err(crate::syscall::ECONNREFUSED);
        };
        let Some(rx) = socket_rx_port(tslot) else {
            return Err(crate::syscall::ECONNREFUSED);
        };
        let mut rec = Vec::with_capacity(28 + payload.len());
        rec.extend_from_slice(&addr_internal(&src));
        rec.extend_from_slice(payload);
        return ipc_port::port_enqueue(rx, ipc_port::PortMessage {
            msg_type: ipc_port::msg_type::DATA,
            data: rec,
            caps: Vec::new(),
            band: 0,
        })
        .map_err(|e| e);
    }
    // 非回环:egress 请求记录 [4B type=0][28B dst][28B src][payload] → netstack
    if payload.len() + 60 > 4096 - 4 {
        return Err(crate::syscall::EMSGSIZE);
    }
    let mut rec = Vec::with_capacity(60 + payload.len());
    rec.extend_from_slice(&0u32.to_le_bytes());
    rec.extend_from_slice(&addr_internal(&dst));
    rec.extend_from_slice(&addr_internal(&src));
    rec.extend_from_slice(payload);
    if crate::virtio_net::req_ring_push(&rec) {
        Ok(())
    } else {
        Err(crate::syscall::ENETUNREACH)
    }
}

fn sockaddr_of(a: &NetAddr) -> Vec<u8> {
    let (bytes, _) = make_sockaddr(a);
    bytes
}

/// recv 的数据面:从 socket 的 rx 端口出队一条记录,返回 (载荷, 源 NetAddr)。
/// 记录 = [28B 内部地址][payload]。
pub fn udp_recv_record(slot: u32) -> Option<(Vec<u8>, NetAddr)> {
    let rx = socket_rx_port(slot)?;
    let msg = ipc_port::port_dequeue(rx)?;
    if msg.data.len() < 28 {
        return None;
    }
    let src = addr_from_internal(&msg.data[..28])?;
    Some((msg.data[28..].to_vec(), src))
}

pub fn udp_has_record(slot: u32) -> bool {
    match socket_rx_port(slot) {
        Some(p) => ipc_port::port_has_message(p),
        None => false,
    }
}

/// netstack→内核 demux 记录的周期排空(virtio_net::tick 调用)。
/// 记录 = [4B type=2][28B dst][28B src][payload](内部地址编码)。
pub fn net_res_tick(pop: fn(&mut [u8]) -> Option<usize>) {
    let mut buf = [0u8; 4096];
    loop {
        let Some(n) = pop(&mut buf) else { return };
        if n < 4 + 56 {
            continue;
        }
        let ty = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        if ty != 2 {
            continue;
        }
        let Some(dst) = addr_from_internal(&buf[4..32]) else { continue };
        let Some(src) = addr_from_internal(&buf[32..60]) else { continue };
        let payload = &buf[60..n];
        let target = {
            let binds = UDP_BINDS.lock();
            binds
                .iter()
                .find(|(a, _)| a.port == dst.port && (*a == dst || a.addr == [0u8; 16]))
                .map(|(_, slot)| *slot)
        };
        let Some(tslot) = target else { continue };
        let Some(rx) = socket_rx_port(tslot) else { continue };
        let mut rec = Vec::with_capacity(28 + payload.len());
        rec.extend_from_slice(&addr_internal(&src));
        rec.extend_from_slice(payload);
        let _ = ipc_port::port_enqueue(rx, ipc_port::PortMessage {
            msg_type: ipc_port::msg_type::DATA,
            data: rec,
            caps: Vec::new(),
            band: 0,
        });
    }
}
