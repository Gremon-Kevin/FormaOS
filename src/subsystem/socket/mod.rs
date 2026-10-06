//! socket 子系统:POSIX socket(BSD 号)= 记录队列端口 + 元数据。
//!
//! 设计(spec 网络模块 M2):
//!   · socket 对象的本体是**一个记录队列端口**(ipc_port,唯一 IPC 原语):
//!     收到的报文作为 DATA 记录入队,记录 = [16B 源 sockaddr_in][载荷]。
//!     阻塞 recv 复用 ipc_wait(port 唤醒机制),poll 复用 port_has_message。
//!   · fd(CapObject::Socket)只是端口 + 元数据的另一张写法——
//!     fd = port right 的 POSIX 外观(macOS fileport 同构)。
//!   · loopback(127.0.0.1)数据面在内核直达:sendto 按目标 (ip,port) 查
//!     UDP 绑定表,记录直接入目标 socket 的 rx 端口。
//!   · TCP(AF_INET STREAM)在 M3 由用户态 netstack 服务接管;M2 建对象、
//!     connect 返回 ECONNREFUSED。
//!
//! sockaddr_in 布局(Linux ABI 兼容,16B):u16 family(2) | u16 port(BE)
//!   | u32 addr | u8 pad[8]。端口序:sockaddr 里网络序;内核表里主机序。

use crate::ipc_port;
use crate::sync::SpinLock;
use alloc::vec::Vec;

pub const AF_INET: u16 = 2;
pub const AF_UNIX: u16 = 1;
pub const SOCK_STREAM: u16 = 1;
pub const SOCK_DGRAM: u16 = 2;

pub const INADDR_ANY: u32 = 0;
pub const LOOPBACK: u32 = 0x7F00_0001; // 127.0.0.1(主机序)

const EPHEMERAL_MIN: u16 = 49152;

/// 内核侧 socket 槽位。
pub struct Socket {
    pub domain: u16,
    pub sock_type: u16,
    pub refs: u32,
    pub rx_port: u32, // 记录队列:入队记录 = [16B src sockaddr_in][payload]
    pub local: Option<([u8; 16])>,
    pub peer: Option<([u8; 16])>,
    pub bound: Option<(u32, u16)>, // (ip 主机序, port 主机序)
    pub shutdown_flags: u8,        // bit0=shutdown rd, bit1=shutdown wr
    pub used: bool,
}

static SOCKETS: SpinLock<Vec<Option<Socket>>> = SpinLock::new(Vec::new());
/// UDP 绑定表:(ip 主机序, port 主机序, socket 槽位)。
static UDP_BINDS: SpinLock<Vec<(u32, u16, u32)>> = SpinLock::new(Vec::new());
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
    if domain != AF_INET || (sock_type != SOCK_DGRAM && sock_type != SOCK_STREAM) {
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
    UDP_BINDS.lock().retain(|(_, _, s)| *s != slot);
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

// ---- sockaddr 帮助(Linux ABI 16B 布局) ----

/// 解析用户 sockaddr_in → (ip 主机序, port 主机序)。family 必须 AF_INET。
pub fn parse_sockaddr_in(raw: &[u8]) -> Option<(u32, u16)> {
    if raw.len() < 8 {
        return None;
    }
    let family = u16::from_le_bytes([raw[0], raw[1]]);
    if family != AF_INET {
        return None;
    }
    let port = u16::from_be_bytes([raw[2], raw[3]]);
    let ip = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
    Some((ip, port))
}

/// (ip, port) 主机序 → 16B sockaddr_in(Linux ABI)。
pub fn make_sockaddr_in(ip: u32, port: u16) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..2].copy_from_slice(&AF_INET.to_le_bytes());
    out[2..4].copy_from_slice(&port.to_be_bytes());
    out[4..8].copy_from_slice(&ip.to_be_bytes());
    out
}

pub fn socket_set_local(slot: u32, sa: [u8; 16], bound: Option<(u32, u16)>) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.local = Some(sa);
        s.bound = bound;
    }
}

pub fn socket_set_peer(slot: u32, sa: [u8; 16], bound: Option<(u32, u16)>) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.peer = Some(sa);
        s.bound = bound;
    }
}

pub fn socket_local(slot: u32) -> Option<[u8; 16]> {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).and_then(|s| s.local)
}

pub fn socket_peer(slot: u32) -> Option<[u8; 16]> {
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

/// UDP 隐式绑定:分配临时端口并登记。
pub fn socket_implicit_bind(slot: u32, ip: u32) -> Option<u16> {
    let mut found: Option<u16> = None;
    {
        let mut binds = UDP_BINDS.lock();
        for _ in 0..0x4000 {
            let p = EPHEMERAL.fetch_add(1, core::sync::atomic::Ordering::AcqRel).wrapping_add(1);
            let p = if p < EPHEMERAL_MIN { EPHEMERAL_MIN | (p & 0xF) } else { p };
            if binds.iter().any(|(_, port, _)| *port == p) {
                continue;
            }
            binds.push((ip, p, slot));
            found = Some(p);
            break;
        }
    }
    let p = found?;
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.bound = Some((ip, p));
        s.local = Some(make_sockaddr_in(ip, p));
    }
    Some(p)
}

/// bind():登记 UDP 绑定表。ip=INADDR_ANY 或 loopback;端口冲突 EADDRINUSE。
pub fn udp_bind(slot: u32, ip: u32, port: u16) -> Result<(), i32> {
    let mut binds = UDP_BINDS.lock();
    if binds.iter().any(|(bip, bport, _)| *bport == port && (*bip == ip || *bip == INADDR_ANY || ip == INADDR_ANY)) {
        return Err(crate::syscall::EADDRINUSE);
    }
    binds.push((ip, port, slot));
    Ok(())
}

/// loopback 发送:目标 (ip,port) → 目标 socket 的 rx 端口入队记录。
/// 记录 = [16B 源 sockaddr_in][载荷]。返回 () 或 errno。
pub fn udp_send_loopback(src_slot: u32, dst_ip: u32, dst_port: u16, payload: &[u8]) -> Result<(), i32> {
    if payload.len() + 16 > ipc_port::PORT_MSG_MAX {
        return Err(crate::syscall::EMSGSIZE);
    }
    // 源地址:发送方的绑定(未绑定时隐式绑定临时端口)
    let src = {
        let g = SOCKETS.lock();
        let s = g.get(src_slot as usize).and_then(|s| s.as_ref()).ok_or(crate::syscall::EBADF)?;
        match s.bound {
            Some((ip, port)) => (ip, port),
            None => {
                drop(g);
                let ip = LOOPBACK;
                let port = socket_implicit_bind(src_slot, ip).ok_or(crate::syscall::EADDRINUSE)?;
                (ip, port)
            }
        }
    };
    let target = {
        let binds = UDP_BINDS.lock();
        binds
            .iter()
            .find(|(bip, bport, _)| *bport == dst_port && (*bip == dst_ip || *bip == INADDR_ANY))
            .map(|(_, _, slot)| *slot)
    };
    let Some(tslot) = target else {
        return Err(crate::syscall::ECONNREFUSED);
    };
    let Some(rx) = socket_rx_port(tslot) else {
        return Err(crate::syscall::ECONNREFUSED);
    };
    let mut rec = Vec::with_capacity(16 + payload.len());
    rec.extend_from_slice(&make_sockaddr_in(src.0, src.1));
    rec.extend_from_slice(payload);
    ipc_port::port_enqueue(rx, ipc_port::PortMessage {
        msg_type: ipc_port::msg_type::DATA,
        data: rec,
        caps: Vec::new(),
        band: 0,
    })
    .map_err(|e| e)
}

/// recv 的数据面:从 socket 的 rx 端口出队一条记录,返回 (载荷, 源 sockaddr)。
pub fn udp_recv_record(slot: u32) -> Option<(Vec<u8>, [u8; 16])> {
    let rx = socket_rx_port(slot)?;
    let msg = ipc_port::port_dequeue(rx)?;
    if msg.data.len() < 16 {
        return None;
    }
    let mut sa = [0u8; 16];
    sa.copy_from_slice(&msg.data[..16]);
    Some((msg.data[16..].to_vec(), sa))
}

pub fn udp_has_record(slot: u32) -> bool {
    match socket_rx_port(slot) {
        Some(p) => ipc_port::port_has_message(p),
        None => false,
    }
}
