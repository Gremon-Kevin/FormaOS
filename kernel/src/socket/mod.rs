//! socket 子系统:POSIX socket(BSD 号)= 记录队列端口 + 元数据。
//!
//! 设计(spec 网络模块 M2/M3):
//!   · socket 对象的本体是**一个记录队列端口**(ipc_port,唯一 IPC 原语):
//!     收到的报文作为 DATA 记录入队,记录 = [28B 源 NetAddr][payload]。
//!     阻塞 recv 复用 ipc_wait(port 唤醒机制),poll 复用 port_has_message。
//!   · fd(CapObject::Socket)只是端口 + 元数据的另一张写法——
//!     fd = port right 的 POSIX 外观(macOS fileport 同构)。
//!   · 内核不跑协议栈：所有 UDP/TCP 出站（含 loopback）都经 netstack；
//!     loopback 由 netstack 反射成 res 记录，内核只按 dst 端口查绑定表。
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
    pub rx_port: u32, // 记录队列:UDP = [28B src][payload];TCP = 裸字节块
    pub local: Option<NetAddr>,
    pub peer: Option<NetAddr>,
    pub bound: Option<NetAddr>,
    pub shutdown_flags: u8, // bit0=shutdown rd, bit1=shutdown wr
    pub used: bool,
    // TCP(M3b,netstack 数据面):conn_id = netstack 连接 id(出站=本槽位,
    // 入站=netstack 分配);established 置位后 send/recv 可用;listening 的
    // socket 收入连接入 pending(accept 队列,存子 socket 槽位)。
    pub conn_id: u32,
    pub established: bool,
    pub listening: bool,
    pub pending: Vec<u32>,
    /// connect 超时预算(syscall 重放间持久;100 × 50ms = 5s)
    pub connect_tries: u32,
    /// socketpair(AF_UNIX) 对端槽位；None = 无本地对端。
    /// 本地连接不经过 netstack：send 直接入对端 rx 端口，recv 复用
    /// SOCK_STREAM 的 rx 端口出队路径。
    pub unix_peer: Option<u32>,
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
    if sock_type != SOCK_STREAM && sock_type != SOCK_DGRAM {
        return None;
    }
    socket_new(domain, sock_type)
}

/// 不做地址族白名单的对象分配（socketpair(AF_UNIX) 也走这里）。
fn socket_new(domain: u16, sock_type: u16) -> Option<usize> {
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
        conn_id: 0,
        established: false,
        listening: false,
        pending: Vec::new(),
        connect_tries: 0,
        unix_peer: None,
    });
    Some(slot)
}

/// socketpair(AF_UNIX, SOCK_STREAM)：建两个已连接端点。
/// 本地对端不占端口号，也不进 UDP/TCP 绑定表；send 直接投递到对端 rx 端口。
pub fn socketpair_unix() -> Option<(u32, u32)> {
    let a = socket_new(AF_UNIX, SOCK_STREAM)? as u32;
    let b = match socket_new(AF_UNIX, SOCK_STREAM) {
        Some(slot) => slot as u32,
        None => {
            socket_close(a);
            return None;
        }
    };
    let linked = {
        let mut g = SOCKETS.lock();
        let a_ok = g
            .get_mut(a as usize)
            .and_then(|s| s.as_mut())
            .map(|s| {
                s.unix_peer = Some(b);
                s.established = true;
            })
            .is_some();
        let b_ok = g
            .get_mut(b as usize)
            .and_then(|s| s.as_mut())
            .map(|s| {
                s.unix_peer = Some(a);
                s.established = true;
            })
            .is_some();
        a_ok && b_ok
    };
    if !linked {
        socket_close(a);
        socket_close(b);
        return None;
    }
    Some((a, b))
}

pub fn socket_domain(slot: u32) -> u16 {
    SOCKETS
        .lock()
        .get(slot as usize)
        .and_then(|s| s.as_ref())
        .map(|s| s.domain)
        .unwrap_or(0)
}

pub fn unix_peer(slot: u32) -> Option<u32> {
    SOCKETS
        .lock()
        .get(slot as usize)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.unix_peer)
}

/// 本地 socketpair 发送：把一块字节作为 STREAM 记录投进对端 rx 端口。
pub fn unix_send(slot: u32, payload: &[u8]) -> Result<(), i32> {
    let peer = match unix_peer(slot) {
        Some(p) => p,
        None => {
            return Err(crate::syscall::ENOTCONN);
        }
    };
    let rx = socket_rx_port(peer).ok_or(crate::syscall::EPIPE)?;
    if ipc_port::port_enqueue(
        rx,
        ipc_port::PortMessage {
            msg_type: ipc_port::msg_type::DATA,
            data: payload.to_vec(),
            caps: Vec::new(),
            band: 0,
            sender: 0,
        },
    )
    .is_err()
    {
        return Err(crate::syscall::EAGAIN);
    }
    Ok(())
}

pub fn socket_addref(slot: u32) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.refs += 1;
    }
}

pub fn socket_close(slot: u32) {
    // 先解除 UDP 绑定(独立锁,避免与 SOCKETS 嵌套)
    UDP_BINDS.lock().retain(|(a, s)| *s != slot);
    let (dead, is_tcp_live, unix_peer) = {
        let mut g = SOCKETS.lock();
        let Some(Some(s)) = g.get_mut(slot as usize) else { return };
        s.refs -= 1;
        // AF_UNIX 本地对端没有 netstack 连接，不能发 TCP close 请求。
        let live = s.sock_type == SOCK_STREAM
            && s.domain != AF_UNIX
            && (s.established || s.listening);
        if s.refs == 0 {
            s.used = false;
            (true, live, s.unix_peer)
        } else {
            (false, false, None)
        }
    };
    if dead && is_tcp_live {
        tcp_close_req(slot);
    }
    if dead {
        if let Some(peer) = unix_peer {
            // 对端读端看到 EOF；入队空记录同时唤醒阻塞中的 recv（否则
            // socketpair 一端关闭后另一端会永久睡眠）。
            if let Some(Some(p)) = SOCKETS.lock().get_mut(peer as usize) {
                p.shutdown_flags |= 1;
            }
            if let Some(rx) = socket_rx_port(peer) {
                let _ = ipc_port::port_enqueue(
                    rx,
                    ipc_port::PortMessage {
                        msg_type: ipc_port::msg_type::DATA,
                        data: Vec::new(),
                        caps: Vec::new(),
                        band: 0,
                        sender: 0,
                    },
                );
            }
        }
    }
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
        net_req_push(&rec);
    }
    Ok(())
}

/// UDP 发送路由:所有目标（含 127/8、::1）统一经 netstack(req 环)；
/// loopback 的反射由 netstack 决定（唯一协议栈 owner），内核只按 dst 端口
/// 把 res 记录交给绑定 socket。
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
    // egress 请求记录 [4B type=0][28B dst][28B src][payload] → netstack
    if payload.len() + 60 > 4096 - 4 {
        return Err(crate::syscall::EMSGSIZE);
    }
    let mut rec = Vec::with_capacity(60 + payload.len());
    rec.extend_from_slice(&0u32.to_le_bytes());
    rec.extend_from_slice(&addr_internal(&dst));
    rec.extend_from_slice(&addr_internal(&src));
    rec.extend_from_slice(payload);
    if net_req_push(&rec) {
        Ok(())
    } else {
        Err(crate::syscall::ENETUNREACH)
    }
}

fn sockaddr_of(a: &NetAddr) -> Vec<u8> {
    let (bytes, _) = make_sockaddr(a);
    bytes
}

// ---------------------------------------------------------------------------
// TCP 数据面(M3b):netstack(smoltcp TcpSocket)记录面。
//   req:type=3 connect [u32 slot][28B dst] / 4 send [u32 slot][payload]
//       / 5 listen [u32 slot][u16 port][u16 backlog] / 9 close [u32 slot]
//   res:type=3 流数据 [u32 slot][payload] → socket rx 端口(裸字节块)
//       type=6 入连接 [u32 listener][u32 conn][28B local][28B remote]
//       type=8 已连接 [u32 slot][28B local][28B remote]
// ---------------------------------------------------------------------------

/// connect() 请求:push req 后由 net_res_tick(type=8)置 established。
pub fn tcp_connect_req(slot: u32, dst: NetAddr) -> Result<(), i32> {
    let mut rec = Vec::with_capacity(36);
    rec.extend_from_slice(&3u32.to_le_bytes());
    rec.extend_from_slice(&slot.to_le_bytes());
    rec.extend_from_slice(&addr_internal(&dst));
    if net_req_push(&rec) {
        Ok(())
    } else {
        Err(crate::syscall::ENETUNREACH)
    }
}

/// 流发送:载荷分片进 req 环(槽 4096B;片 ≤ 4000B)。
/// 推 conn_id(出站=槽位;入站=netstack 分配的 0x4000+)而非槽位号——
/// netstack 按 conn_id 查连接。
pub fn tcp_send_req(slot: u32, payload: &[u8]) -> Result<(), i32> {
    let conn = socket_conn_id(slot);
    for chunk in payload.chunks(4000) {
        let mut rec = Vec::with_capacity(8 + chunk.len());
        rec.extend_from_slice(&4u32.to_le_bytes());
        rec.extend_from_slice(&conn.to_le_bytes());
        rec.extend_from_slice(chunk);
        if !net_req_push(&rec) {
            return Err(crate::syscall::EAGAIN); // req 环满:netstack 未跟上
        }
    }
    Ok(())
}

/// listen() 请求。
pub fn tcp_listen_req(slot: u32, port: u16, backlog: u16) -> Result<(), i32> {
    let mut rec = Vec::with_capacity(12);
    rec.extend_from_slice(&5u32.to_le_bytes());
    rec.extend_from_slice(&slot.to_le_bytes());
    rec.extend_from_slice(&port.to_le_bytes());
    rec.extend_from_slice(&backlog.to_le_bytes());
    if net_req_push(&rec) {
        Ok(())
    } else {
        Err(crate::syscall::ENETUNREACH)
    }
}

/// close():通知 netstack 关闭连接(发送 FIN)。按 conn_id 寻址。
pub fn tcp_close_req(slot: u32) {
    let mut rec = Vec::with_capacity(8);
    rec.extend_from_slice(&9u32.to_le_bytes());
    rec.extend_from_slice(&socket_conn_id(slot).to_le_bytes());
    net_req_push(&rec);
}

pub fn socket_conn_id(slot: u32) -> u32 {
    SOCKETS
        .lock()
        .get(slot as usize)
        .and_then(|s| s.as_ref())
        .map(|s| if s.conn_id == 0 { slot } else { s.conn_id })
        .unwrap_or(slot)
}

/// connect 重放计数(syscall 每次重放自增;首放返回 1)。
pub fn tcp_bump_connect_tries(slot: u32) -> u32 {
    let mut g = SOCKETS.lock();
    if let Some(Some(s)) = g.get_mut(slot as usize) {
        s.connect_tries += 1;
        s.connect_tries
    } else {
        0
    }
}

pub fn tcp_reset_connect_tries(slot: u32) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.connect_tries = 0;
    }
}

pub fn tcp_established(slot: u32) -> bool {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).map(|s| s.established).unwrap_or(false)
}

pub fn tcp_listening(slot: u32) -> bool {
    SOCKETS.lock().get(slot as usize).and_then(|s| s.as_ref()).map(|s| s.listening).unwrap_or(false)
}

/// listen() 请求已被 netstack 接受(推完 req 后置位)。
pub fn tcp_set_listening(slot: u32) {
    if let Some(Some(s)) = SOCKETS.lock().get_mut(slot as usize) {
        s.listening = true;
    }
}

/// accept():从 listener 的 pending 队列弹一个子 socket 槽位。
pub fn tcp_pop_pending(listener: u32) -> Option<u32> {
    let mut g = SOCKETS.lock();
    let s = g.get_mut(listener as usize)?.as_mut()?;
    if s.pending.is_empty() {
        None
    } else {
        Some(s.pending.remove(0))
    }
}

/// 流接收:从 socket rx 端口出队一块裸字节。
pub fn tcp_recv_record(slot: u32) -> Option<Vec<u8>> {
    let rx = socket_rx_port(slot)?;
    let mut msg = ipc_port::port_dequeue(rx)?;
    Some(core::mem::take(&mut msg.data))
}

/// 入站连接 conn_id → 内核子 socket 槽位。
fn slot_by_conn(conn: u32) -> Option<u32> {
    SOCKETS
        .lock()
        .iter()
        .position(|s| s.as_ref().is_some_and(|s| s.conn_id == conn))
        .map(|i| i as u32)
}

/// 流数据 → socket rx 端口(res type=3)。
fn tcp_deliver(conn: u32, payload: &[u8]) {
    // 入站连接 conn_id = netstack 分配(0x4000+),非内核槽位:按 conn_id 反查
    let slot = if conn < 0x4000 { Some(conn) } else { slot_by_conn(conn) };
    let Some(slot) = slot else { return };
    let rx = socket_rx_port(slot);
    if let Some(rx) = rx {
        let _ = ipc_port::port_enqueue(rx, ipc_port::PortMessage {
            msg_type: ipc_port::msg_type::DATA,
            data: payload.to_vec(),
            caps: Vec::new(),
            band: 0,
            sender: 0,
        });
    }
}

/// 入连接(res type=6):建子 socket 进 listener 的 accept 队列。
fn tcp_incoming(listener: u32, conn: u32, local: NetAddr, remote: NetAddr) {
    let Some(child) = socket_create(local.family, SOCK_STREAM) else { return };
    let child = child as u32;
    {
        let mut g = SOCKETS.lock();
        if let Some(Some(s)) = g.get_mut(child as usize) {
            s.conn_id = conn;
            s.local = Some(local);
            s.bound = Some(local);
            s.peer = Some(remote);
            s.established = true;
        }
    }
    if let Some(Some(l)) = SOCKETS.lock().get_mut(listener as usize) {
        l.pending.push(child);
    }
}

/// 出站连接就绪(res type=8)。
fn tcp_connected(slot: u32, local: NetAddr, remote: NetAddr) {
    let mut g = SOCKETS.lock();
    if let Some(Some(s)) = g.get_mut(slot as usize) {
        s.established = true;
        s.local = Some(local);
        s.bound = Some(local);
        s.peer = Some(remote);
    }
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

// ---------------------------------------------------------------------------
// net0-req 写侧（内核 → 用户态 netstack）
//
// 环由 netdrv 服务通过 SYS_DEVMGR_SHM_CREATE 建名；内核不再持有 kmod 回调。
// 每次调用按名字查共享对象（netdrv 重启后自动指向新环），逐页经 phys_win
// 读写。单写者由 REQ_LOCK 串行化。
// ---------------------------------------------------------------------------

const REQ_RING_NAME: &[u8] = b"net0-req";
const RING_HDR: u64 = 64;
static REQ_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());

fn ring_read_u32(shm: u64, off: u64) -> Option<u32> {
    let phys = crate::vmm::anon_shm_frame_lookup(shm, off / 4096)?;
    let p = crate::vmm::phys_win(phys) as *const u8;
    Some(unsafe { core::ptr::read_volatile(p.add((off % 4096) as usize) as *const u32) })
}

fn ring_write(shm: u64, off: u64, data: &[u8]) -> bool {
    let mut done = 0usize;
    while done < data.len() {
        let at = off + done as u64;
        let Some(phys) = crate::vmm::anon_shm_frame_lookup(shm, at / 4096) else {
            return false;
        };
        let po = (at % 4096) as usize;
        let n = (4096 - po).min(data.len() - done);
        let p = crate::vmm::phys_win(phys) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(data[done..].as_ptr(), p.add(po), n);
        }
        done += n;
    }
    true
}

/// socket 出站路径：把一条请求记录写进 net0-req。
pub fn net_req_push(data: &[u8]) -> bool {
    let _g = REQ_LOCK.lock();
    let Some(shm) = crate::ipc_namespace::shm_lookup(REQ_RING_NAME) else {
        return false;
    };
    let (Some(head), Some(tail), Some(cap), Some(slot)) = (
        ring_read_u32(shm, 0),
        ring_read_u32(shm, 4),
        ring_read_u32(shm, 8),
        ring_read_u32(shm, 12),
    ) else {
        return false;
    };
    if cap == 0 || slot == 0 || data.len() + 4 > slot as usize {
        return false;
    }
    if head.wrapping_sub(tail) >= cap {
        return false;
    }
    let off = RING_HDR + (head % cap) as u64 * slot as u64;
    if !ring_write(shm, off, &(data.len() as u32).to_le_bytes()) {
        return false;
    }
    if !ring_write(shm, off + 4, data) {
        return false;
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    ring_write(shm, 0, &head.wrapping_add(1).to_le_bytes())
}

/// netstack→内核 demux 记录的单条入口(netdrv 经 SYS_NET_RES_DELIVER 调用)。
/// 统一记录 = [4B type][...]:
///   2 UDP demux:[28B dst][28B src][payload] → 绑定 socket 记录端口
///   3 流数据:   [u32 slot][payload]        → socket 记录端口(裸字节)
///   6 入连接:   [u32 listener][u32 conn][28B local][28B remote]
///   8 已连接:   [u32 slot][28B local][28B remote]
pub fn net_res_record(buf: &[u8]) {
    let n = buf.len();
    if n < 4 {
        return;
    }
    let ty = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    match ty {
        2 => self::udp_demux(&buf[4..n]),
        3 => {
            if n >= 8 {
                tcp_deliver(
                    u32::from_le_bytes(buf[4..8].try_into().unwrap()),
                    &buf[8..n],
                );
            }
        }
        6 => {
            if n >= 4 + 4 + 4 + 56 {
                let listener = u32::from_le_bytes(buf[4..8].try_into().unwrap());
                let conn = u32::from_le_bytes(buf[8..12].try_into().unwrap());
                if let (Some(local), Some(remote)) = (
                    addr_from_internal(&buf[12..40]),
                    addr_from_internal(&buf[40..68]),
                ) {
                    tcp_incoming(listener, conn, local, remote);
                }
            }
        }
        8 => {
            if n >= 4 + 4 + 56 {
                let slot = u32::from_le_bytes(buf[4..8].try_into().unwrap());
                if let (Some(local), Some(remote)) = (
                    addr_from_internal(&buf[8..36]),
                    addr_from_internal(&buf[36..64]),
                ) {
                    tcp_connected(slot, local, remote);
                }
            }
        }
        _ => {}
    }
}

/// UDP demux(type=2):按 dst 端口 + 绑定表路由到 socket 记录端口。
fn udp_demux(buf: &[u8]) {
    let n = buf.len();
    if n < 56 {
        return;
    }
    let Some(dst) = addr_from_internal(&buf[0..28]) else { return };
    let Some(src) = addr_from_internal(&buf[28..56]) else { return };
    let payload = &buf[56..n];
    let target = {
        let binds = UDP_BINDS.lock();
        binds
            .iter()
            .find(|(a, _)| a.port == dst.port && (*a == dst || a.addr == [0u8; 16]))
            .map(|(_, slot)| *slot)
    };
    let Some(tslot) = target else { return };
    let Some(rx) = socket_rx_port(tslot) else { return };
    let mut rec = Vec::with_capacity(28 + payload.len());
    rec.extend_from_slice(&addr_internal(&src));
    rec.extend_from_slice(payload);
    let _ = ipc_port::port_enqueue(rx, ipc_port::PortMessage {
        msg_type: ipc_port::msg_type::DATA,
        data: rec,
        caps: Vec::new(),
        band: 0,
        sender: 0,
    });
}
