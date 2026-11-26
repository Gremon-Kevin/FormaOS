//! socket 系统调用(BSD 号)——M2 范围:AF_INET DGRAM loopback 全量,
//! STREAM 建对象/connect ECONNREFUSED(TCP 由 M3 netstack 接管)。
//! 参数用户内存访问一律 copy_from_user/copy_to_user(check_user_ptr 门)。

use super::{
    check_user_ptr, copy_from_user, copy_to_user, current_proc_slot,
    EAFNOSUPPORT, EAGAIN, EBADF, EINVAL, EISCONN, EMSGSIZE, ENOMEM, ENOTCONN, EOPNOTSUPP,
    EFAULT, EADDRINUSE, EDESTADDRREQ, ETIMEDOUT, ESRCH, EPERM, EMFILE,
};
use super::sys_ipc::{cap_entry, set_cap_entry};
use crate::syscall::block_and_restart_syscall;
use crate::process::{CapEntry, CapObject, CAP_DUP, CAP_READ, CAP_WRITE};
use crate::socket;

fn sock_obj(slot: usize, fd: usize) -> Option<u32> {
    match cap_entry(slot, fd).object {
        CapObject::Socket(id) => Some(id),
        _ => None,
    }
}

/// Look up a socket fd and require a capability right.  Data-path operations
/// use this so cap_restrict(CAP_READ) is honoured by send/recv as well as by
/// the generic read/write entry points.
fn sock_obj_right(slot: usize, fd: usize, need: u32) -> Result<u32, i32> {
    let entry = cap_entry(slot, fd);
    match entry.object {
        CapObject::Socket(id) if entry.has(need) => Ok(id),
        CapObject::Socket(_) => Err(EPERM),
        _ => Err(EBADF),
    }
}

/// DGRAM 记录拷出:载荷 → buf,源地址 → sockaddr。
///
/// `addrlen` 是 **socklen_t\***(libc `recvfrom` 约定:传入容量、回收真实
/// 长度),与 `sendto` 的第 6 参(长度值)不同。`addr_cap` 是调用方声明的
/// sockaddr 缓冲容量。
fn copy_dgram_out(
    buf: u64,
    len: u64,
    addr: u64,
    addr_cap: usize,
    addrlen: u64,
    payload: alloc::vec::Vec<u8>,
    src: socket::NetAddr,
) -> i32 {
    let n = (payload.len() as u64).min(len) as usize;
    if n > 0 && copy_to_user(buf, &payload[..n]).is_err() {
        return EFAULT;
    }
    if addr != 0 {
        let (bytes, real) = socket::make_sockaddr(&src);
        // 只写调用方声明容量内的字节(POSIX:min(*addrlen, sizeof(sockaddr)))。
        let outlen = addr_cap.min(bytes.len());
        if outlen > 0 && copy_to_user(addr, &bytes[..outlen]).is_err() {
            return EFAULT;
        }
        // 回写真实长度(socklen_t* 约定);失败不掩盖已交付的载荷。
        let _ = copy_to_user(addrlen, &(real as u32).to_le_bytes());
    }
    n as i32
}

/// socket(domain, type, protocol) -> fd
pub(super) fn sys_socket(domain: u64, type_: u64, _protocol: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = socket::socket_create(domain as u16, (type_ & 0xFF) as u16) else {
        return EAFNOSUPPORT;
    };
    let Some(fd) = super::alloc_fd(slot) else {
        socket::socket_close(idx as u32);
        return ENOMEM;
    };
    set_cap_entry(slot, fd, CapEntry {
        object: CapObject::Socket(idx as u32),
        rights: CAP_READ | CAP_WRITE | CAP_DUP,
    });
    fd as i32
}

/// bind(fd, sockaddr*, len)
pub(super) fn sys_bind(fd: u64, addr: u64, len: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    if len < 8 || check_user_ptr(addr, len).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; 28];
    let n = (len as usize).min(28);
    if copy_from_user(addr, &mut raw[..n]).is_err() {
        return EFAULT;
    }
    let Some(a) = socket::parse_sockaddr(&raw) else {
        return EAFNOSUPPORT;
    };
    match socket::udp_bind(idx, a) {
        Ok(()) => {
            socket::socket_set_local(idx, a);
            0
        }
        Err(e) => e,
    }
}

/// listen(fd, backlog):登记 listener 并向 netstack 推 listen 请求。
pub(super) fn sys_listen(fd: u64, backlog: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    match socket::socket_kind(idx) {
        Some((_, socket::SOCK_STREAM)) => {
            let Some(sa) = socket::socket_local(idx) else {
                return EDESTADDRREQ; // 未 bind
            };
            socket::tcp_listen_req(idx, sa.port, (backlog as u16).clamp(1, 128));
            socket::tcp_set_listening(idx);
            0
        }
        Some(_) => EOPNOTSUPP,
        None => EBADF,
    }
}

/// connect(fd, sockaddr*, len):UDP = 记录对端;STREAM = netstack TCP
/// (阻塞至连接建立,res type=8 置 established;10s 超时)。
pub(super) fn sys_connect(fd: u64, addr: u64, len: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    if len < 8 || check_user_ptr(addr, len).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; 28];
    let n = (len as usize).min(28);
    if copy_from_user(addr, &mut raw[..n]).is_err() {
        return EFAULT;
    }
    let Some(a) = socket::parse_sockaddr(&raw) else {
        return EAFNOSUPPORT;
    };
    match socket::socket_kind(idx) {
        Some((_, socket::SOCK_DGRAM)) => {
            if socket::socket_peer(idx).is_some() {
                return EISCONN;
            }
            let any = if a.family == socket::AF_INET6 {
                socket::NetAddr { family: socket::AF_INET6, port: 0, addr: [0; 16] }
            } else {
                socket::NetAddr { family: socket::AF_INET, port: 0, addr: [0; 16] }
            };
            if socket::socket_implicit_bind(idx, any).is_none() {
                return EADDRINUSE;
            }
            socket::socket_set_peer(idx, a);
            0
        }
        Some((_, socket::SOCK_STREAM)) => {
            if socket::tcp_established(idx) {
                return 0;
            }
            // 重放安全:req 只在首次推送;超时预算跨重放累计(200 × 50ms = 10s)。
            let tries = socket::tcp_bump_connect_tries(idx);
            if tries == 1 || tries % 50 == 0 {
                crate::dmesg::log(
                    crate::dmesg::LOG_INFO,
                    &alloc::format!("[net] connect replay slot={} tries={}", idx, tries),
                );
            }
            if tries == 1 {
                if let Err(e) = socket::tcp_connect_req(idx, a) {
                    return e;
                }
            } else if tries > 200 {
                socket::tcp_reset_connect_tries(idx);
                return ETIMEDOUT;
            }
            // 睡 50ms 后重放本 syscall(timerfd 同款:Blocked + 定时器堆唤醒)
            crate::syscall::sys_time::sleep_until_deadline(crate::time::now_ns() + 50_000_000, 0);
            return block_and_restart_syscall();
        }
        _ => EBADF,
    }
}

/// sendto(fd, buf, len, flags, addr*, addrlen)
///
/// 第 6 参 `addrlen` 是**长度值**(与 recvfrom 的 socklen_t* 不同)。
pub(super) fn sys_sendto(fd: u64, buf: u64, len: u64, _flags: u64, addr: u64, addrlen: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let idx = match sock_obj_right(slot, fd as usize, CAP_WRITE) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if len == 0 {
        return 0;
    }
    // 存量修复(安全):len 是用户给的裸 u64——此前直接 alloc::vec![0u8; len]
    // 让普通用户一次请求就能吃掉内核堆(alloc_error_handler 是
    // panic!("kernel OOM")+abort,整机挂)。按 64 KiB 封顶,超出返 EMSGSIZE
    // (与 sys_read 的 32 KiB 封顶、sys_ioq 的 4096 同款纪律)。
    const MAX_SEND: u64 = 64 * 1024;
    if len > MAX_SEND {
        return EMSGSIZE;
    }
    if check_user_ptr(buf, len).is_err() {
        return EFAULT;
    }
    // 预分配失败走 ENOMEM 而不是 alloc_error_handler(整机 abort)。
    let mut payload = alloc::vec::Vec::new();
    if payload.try_reserve_exact(len as usize).is_err() {
        return ENOMEM;
    }
    payload.resize(len as usize, 0);
    if copy_from_user(buf, &mut payload).is_err() {
        return EFAULT;
    }
    match socket::socket_kind(idx) {
        Some((socket::AF_UNIX, _)) => match socket::unix_send(idx, &payload) {
            Ok(()) => len as i32,
            Err(e) => e,
        },
        Some((_, socket::SOCK_DGRAM)) => {
            let dst = if addr != 0 && addrlen >= 8 {
                if check_user_ptr(addr, addrlen).is_err() {
                    return EFAULT;
                }
                let mut raw = [0u8; 28];
                let n = (addrlen as usize).min(28);
                if copy_from_user(addr, &mut raw[..n]).is_err() {
                    return EFAULT;
                }
                socket::parse_sockaddr(&raw)
            } else if let Some(sa) = socket::socket_peer(idx) {
                Some(sa)
            } else {
                None
            };
            let Some(dst) = dst else {
                return if addr == 0 { crate::syscall::EDESTADDRREQ } else { EAFNOSUPPORT };
            };
            match socket::udp_send(idx, dst, &payload) {
                Ok(()) => len as i32,
                Err(e) => e,
            }
        }
        Some((_, socket::SOCK_STREAM)) => {
            if !socket::tcp_established(idx) {
                return ENOTCONN;
            }
            match socket::tcp_send_req(idx, &payload) {
                Ok(()) => len as i32,
                Err(e) => e,
            }
        }
        _ => EBADF,
    }
}

/// send(fd, buf, len, flags) = sendto 无地址(用 peer)
pub(super) fn sys_send(fd: u64, buf: u64, len: u64, flags: u64) -> i32 {
    sys_sendto(fd, buf, len, flags, 0, 0)
}

/// recvfrom(fd, buf, len, flags, addr*, addrlen*) -> 载荷字节数
///
/// ABI 说明(存量修复):第 6 参 `addrlen` 是 **socklen_t\***(libc `recvfrom`
/// 传 `&mut socklen_t`),不是长度值——`sendto` 的第 6 参才是长度。此前的
/// 实现把 `addrlen` 当长度用(容量取 `min(addrlen, 16)`,恒为 16),并额外
/// 往 `addrlen` 这个「长度值」上写 4 字节真实长度。现按 socklen_t* 约定:
/// 先读调用方声明的 sockaddr 容量 → 只写容量内的字节 → 回写真实长度。
pub(super) fn sys_recvfrom(fd: u64, buf: u64, len: u64, _flags: u64, addr: u64, addrlen: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let idx = match sock_obj_right(slot, fd as usize, CAP_READ) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if len > 0 && check_user_ptr(buf, len).is_err() {
        return EFAULT;
    }
    // 源地址容量:调用方在 *addrlen 里声明 sockaddr 缓冲大小。
    let mut addr_cap = 0usize;
    if addr != 0 {
        if check_user_ptr(addrlen, 4).is_err() {
            return EFAULT;
        }
        let mut raw = [0u8; 4];
        if copy_from_user(addrlen, &mut raw).is_err() {
            return EFAULT;
        }
        addr_cap = u32::from_le_bytes(raw) as usize;
        // sockaddr 最大 28B(sockaddr_in6);容量只用于裁剪拷贝长度。
        if check_user_ptr(addr, addr_cap.min(28) as u64).is_err() {
            return EFAULT;
        }
    }
    if socket::socket_shutdown_flags(idx) & 1 != 0 {
        return 0; // 读端关闭:EOF
    }
    match socket::socket_kind(idx) {
        Some((_, socket::SOCK_DGRAM)) => {
            // MSG_DONTWAIT:非阻塞语义
            if _flags & 0x40 != 0 {
                return match socket::udp_recv_record(idx) {
                    Some((payload, src)) => {
                        copy_dgram_out(buf, len, addr, addr_cap, addrlen, payload, src)
                    }
                    None => EAGAIN,
                };
            }
            let Some((payload, src)) = socket::udp_recv_record(idx) else {
                // 阻塞等待:挂到 socket 的 rx 记录端口(同 sys_port_recv 模式);
                // port_enqueue 唤醒后 syscall 重启,重新 dequeue。
                let Some(rx) = socket::socket_rx_port(idx) else { return EBADF };
                let pid = crate::sched::current_pid();
                {
                    let mut procs = crate::process::table_locked();
                    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                        let cur_tid = crate::sched::current_tid();
                        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                            t.ipc_wait_kind = 2;
                            t.ipc_wait_id = rx;
                            t.ipc_block_tick = crate::time::ticks();
                            t.state = crate::process::ThreadState::Blocked;
                        }
                    }
                }
                if let Some((payload, src)) = socket::udp_recv_record(idx) {
                    // 双检:记录已在「置 Blocked 前」入队、唤醒已跑过——直接交付
                    let cur_tid = crate::sched::current_tid();
                    let mut procs = crate::process::table_locked();
                    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                            crate::sched::rq_remove_all(pid, cur_tid);
                            t.ipc_wait_kind = 0;
                            t.ipc_wait_id = 0;
                            t.state = crate::process::ThreadState::Running;
                        }
                    }
                    drop(procs);
                    return copy_dgram_out(buf, len, addr, addr_cap, addrlen, payload, src);
                }
                return block_and_restart_syscall();
            };
            copy_dgram_out(buf, len, addr, addr_cap, addrlen, payload, src)
        }
        Some((_, socket::SOCK_STREAM)) => {
            // 流 = 字节投影:rx 端口上每条记录是一块连续字节,recv 返回
            // 一块(可少于请求长度,POSIX TCP 允许)。EOF:shutdown 读端。
            if socket::socket_shutdown_flags(idx) & 1 != 0 {
                return 0;
            }
            if let Some(data) = socket::tcp_recv_record(idx) {
                let n = (data.len() as u64).min(len) as usize;
                if n > 0 && copy_to_user(buf, &data[..n]).is_err() {
                    return EFAULT;
                }
                return n as i32;
            }
            if _flags & 0x40 != 0 {
                return EAGAIN; // MSG_DONTWAIT
            }
            // 阻塞:挂 rx 记录端口(sys_port_recv 同款),入队唤醒后重放
            let Some(rx) = socket::socket_rx_port(idx) else { return EBADF };
            let pid = crate::sched::current_pid();
            {
                let mut procs = crate::process::table_locked();
                if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                    if let Some(t) = p.threads.iter_mut().find(|t| t.tid == crate::sched::current_tid()) {
                        t.ipc_wait_kind = 2;
                        t.ipc_wait_id = rx;
                        t.state = crate::process::ThreadState::Blocked;
                    }
                }
            }
            if let Some(data) = socket::tcp_recv_record(idx) {
                // 双检:唤醒已跑过——恢复运行态并直接交付
                crate::sched::rq_remove_all(pid, crate::sched::current_tid());
                let mut procs = crate::process::table_locked();
                if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                    if let Some(t) = p.threads.iter_mut().find(|t| t.tid == crate::sched::current_tid()) {
                        t.ipc_wait_kind = 0;
                        t.ipc_wait_id = 0;
                        t.state = crate::process::ThreadState::Running;
                    }
                }
                // 同 sys_fs 的 TCP 读：`copy_to_user` 会再次拿 PROCS，
                // 必须先把这里的 guard 放掉（0005 §12.83）。
                drop(procs);
                let n = (data.len() as u64).min(len) as usize;
                if n > 0 && copy_to_user(buf, &data[..n]).is_err() {
                    return EFAULT;
                }
                return n as i32;
            }
            block_and_restart_syscall()
        }
        _ => EBADF,
    }
}

/// recv(fd, buf, len, flags)
pub(super) fn sys_recv(fd: u64, buf: u64, len: u64, flags: u64) -> i32 {
    sys_recvfrom(fd, buf, len, flags, 0, 0)
}

/// getsockname(fd, addr*, len*)
pub(super) fn sys_getsockname(fd: u64, addr: u64, lenp: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    let Some(sa) = socket::socket_local(idx) else {
        return EINVAL;
    };
    write_sockaddr(addr, lenp, &sa)
}

/// getpeername(fd, addr*, len*)
pub(super) fn sys_getpeername(fd: u64, addr: u64, lenp: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    let Some(sa) = socket::socket_peer(idx) else {
        return ENOTCONN;
    };
    write_sockaddr(addr, lenp, &sa)
}

fn write_sockaddr(addr: u64, lenp: u64, a: &socket::NetAddr) -> i32 {
    let (bytes, real) = socket::make_sockaddr(a);
    if check_user_ptr(lenp, 4).is_err() || check_user_ptr(addr, bytes.len() as u64).is_err() {
        return EFAULT;
    }
    let mut cap = [0u8; 4];
    if copy_from_user(lenp, &mut cap).is_err() {
        return EFAULT;
    }
    let cap_len = u32::from_le_bytes(cap) as usize;
    let n = cap_len.min(bytes.len());
    if copy_to_user(addr, &bytes[..n]).is_err() {
        return EFAULT;
    }
    if copy_to_user(lenp, &(real as u32).to_le_bytes()).is_err() {
        return EFAULT;
    }
    0
}

/// getsockopt(fd, level, optname, optval*, optlen*)——M2:返回 0 值占位。
pub(super) fn sys_getsockopt(fd: u64, _level: u64, _opt: u64, optval: u64, optlen: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    if sock_obj(slot, fd as usize).is_none() {
        return EBADF;
    }
    if optval == 0 || optlen < 4 || check_user_ptr(optval, 4).is_err() {
        return EFAULT;
    }
    copy_to_user(optval, &0u32.to_le_bytes());
    copy_to_user(optlen, &4u32.to_le_bytes());
    0
}

/// setsockopt(fd, level, optname, optval*, optlen)——M2:吞掉(SO_* 白名单略)。
pub(super) fn sys_setsockopt(fd: u64, _level: u64, _opt: u64, optval: u64, optlen: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    if sock_obj(slot, fd as usize).is_none() {
        return EBADF;
    }
    if optlen != 0 && (optval == 0 || check_user_ptr(optval, optlen).is_err()) {
        return EFAULT;
    }
    0
}

/// shutdown(fd, how)
pub(super) fn sys_shutdown(fd: u64, how: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    socket::socket_shutdown(idx, how as i32);
    0
}

/// accept(fd, addr*, len*):从 listener 的 pending 队列取子 socket
/// (netstack res type=6 入队);无连接时阻塞等待。
pub(super) fn sys_accept(fd: u64, addr: u64, _len: u64, _flags: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(idx) = sock_obj(slot, fd as usize) else { return EBADF };
    if !socket::tcp_listening(idx) {
        return EINVAL;
    }
    loop {
        if let Some(child) = socket::tcp_pop_pending(idx) {
            // 可选对端地址回填(addrlen 更新暂缺,M3b 测试不依赖)
            if addr != 0 {
                if let Some(sa) = socket::socket_peer(child) {
                    let (bytes, _) = socket::make_sockaddr(&sa);
                    let _ = copy_to_user(addr, &bytes[..bytes.len()]);
                }
            }
            let Some(nfd) = super::alloc_fd(slot) else {
                socket::socket_close(child);
                return ENOMEM;
            };
            set_cap_entry(slot, nfd, CapEntry {
                object: CapObject::Socket(child),
                rights: CAP_READ | CAP_WRITE | CAP_DUP,
            });
            return nfd as i32;
        }
        // 无连接:睡 50ms 后重放本 syscall(timerfd 同款)
        crate::syscall::sys_time::sleep_until_deadline(crate::time::now_ns() + 50_000_000, 0);
        return block_and_restart_syscall();
    }
}

// -----------------------------------------------------------------------
// sendmsg / recvmsg / socketpair / if_nametoindex
//
// msghdr 与 iovec 按 Linux x86_64 64 位布局（libsystem 直接传用户结构）。
// 本实现不支持 ancillary data：msg_control 非空但被忽略（不产生 ENOSYS），
// 向量按段循环到现有 sendto/recvfrom 单段路径上。
// -----------------------------------------------------------------------

#[repr(C)]
struct Msghdr {
    msg_name: u64,
    msg_namelen: u32,
    _pad0: u32,
    msg_iov: u64,
    msg_iovlen: u64,
    msg_control: u64,
    msg_controllen: u64,
    msg_flags: i32,
    _pad1: i32,
}

#[repr(C)]
struct Iovec {
    base: u64,
    len: u64,
}

pub(super) fn sys_sendmsg(fd: u64, msg: u64, flags: u64) -> i32 {
    let mut raw = [0u8; core::mem::size_of::<Msghdr>()];
    if copy_from_user(msg, &mut raw).is_err() {
        return EFAULT;
    }
    let m = unsafe { &*(raw.as_ptr() as *const Msghdr) };
    let iovlen = m.msg_iovlen.min(1024) as usize;
    let mut total = 0i32;
    for i in 0..iovlen {
        let mut ib = [0u8; core::mem::size_of::<Iovec>()];
        if copy_from_user(m.msg_iov + (i as u64) * 16, &mut ib).is_err() {
            return if total > 0 { total } else { EFAULT };
        }
        let iv = unsafe { &*(ib.as_ptr() as *const Iovec) };
        let r = sys_sendto(fd, iv.base, iv.len, flags, m.msg_name, m.msg_namelen as u64);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
    }
    total
}

pub(super) fn sys_recvmsg(fd: u64, msg: u64, flags: u64) -> i32 {
    let mut raw = [0u8; core::mem::size_of::<Msghdr>()];
    if copy_from_user(msg, &mut raw).is_err() {
        return EFAULT;
    }
    let m = unsafe { &*(raw.as_ptr() as *const Msghdr) };
    let iovlen = m.msg_iovlen.min(1024) as usize;
    let mut total = 0i32;
    let mut namelen = m.msg_namelen;
    let addrlen_ptr = if m.msg_name != 0 {
        &mut namelen as *mut u32 as u64
    } else {
        0
    };
    for i in 0..iovlen {
        let mut ib = [0u8; core::mem::size_of::<Iovec>()];
        if copy_from_user(m.msg_iov + (i as u64) * 16, &mut ib).is_err() {
            return if total > 0 { total } else { EFAULT };
        }
        let iv = unsafe { &*(ib.as_ptr() as *const Iovec) };
        let r = sys_recvfrom(fd, iv.base, iv.len, flags, m.msg_name, addrlen_ptr);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
        // 短读（recvfrom 一次交付一块）就停止：继续循环会阻塞在下一段。
        if (r as u64) < iv.len {
            break;
        }
    }
    // msg_flags 清零；msg_namelen 回写（内核 recvfrom 已写进局部变量）。
    let _ = copy_to_user(msg + 40, &namelen.to_le_bytes());
    let _ = copy_to_user(msg + 48, &0i32.to_le_bytes());
    total
}

/// socketpair(AF_UNIX, SOCK_STREAM, 0, sv)：真正的双端本地流。
/// 其它地址族/类型明确返回 EAFNOSUPPORT（不返回假 fd，也不落到 ENOSYS）。
pub(super) fn sys_socketpair(domain: u64, type_: u64, _protocol: u64, sv: u64) -> i32 {
    if domain != socket::AF_UNIX as u64 {
        return EAFNOSUPPORT;
    }
    if type_ & 0xF != socket::SOCK_STREAM as u64 {
        return EOPNOTSUPP;
    }
    if check_user_ptr(sv, 8).is_err() {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH };
    let Some((a, b)) = socket::socketpair_unix() else { return ENOMEM };
    let fa = match super::alloc_fd(slot) {
        Some(fd) => fd,
        None => {
            socket::socket_close(a);
            socket::socket_close(b);
            return EMFILE;
        }
    };
    set_cap_entry(slot, fa, CapEntry {
        object: CapObject::Socket(a),
        rights: CAP_READ | CAP_WRITE | CAP_DUP,
    });
    let fb = match super::alloc_fd(slot) {
        Some(fd) => fd,
        None => {
            set_cap_entry(slot, fa, CapEntry::free());
            socket::socket_close(a);
            socket::socket_close(b);
            return EMFILE;
        }
    };
    set_cap_entry(slot, fb, CapEntry {
        object: CapObject::Socket(b),
        rights: CAP_READ | CAP_WRITE | CAP_DUP,
    });
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&(fa as i32).to_le_bytes());
    out[4..8].copy_from_slice(&(fb as i32).to_le_bytes());
    if copy_to_user(sv, &out).is_err() {
        set_cap_entry(slot, fa, CapEntry::free());
        set_cap_entry(slot, fb, CapEntry::free());
        socket::socket_close(a);
        socket::socket_close(b);
        return EFAULT;
    }
    0
}

/// if_nametoindex：内核只拥有 loopback 的确定身份；其它网卡由 netstack
/// 管理，名称空间尚未向下注册，因此返回 ENODEV（明确的"不存在"，不是 ENOSYS）。
pub(super) fn sys_if_nametoindex(name_ptr: u64) -> i32 {
    let mut buf = [0u8; 16];
    if copy_from_user(name_ptr, &mut buf).is_err() {
        return EFAULT;
    }
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    if &buf[..n] == b"lo" {
        1
    } else {
        crate::syscall::ENODEV
    }
}
