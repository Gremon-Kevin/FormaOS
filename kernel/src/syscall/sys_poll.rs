use super::*;

const TIOCGWINSZ: u64 = 0x5413;
const TIOCSWINSZ: u64 = 0x5414;
const TIOCGPGRP: u64 = 0x540F;
// TIOCSCTTY（0x540E）：成为控制终端。FormaOS 的控制终端语义由 pty 前台
// pid + 会话（setsid）表达，此处登记性应答成功即可（shadow-utils 的
// pty 会话搭建用它）。
const TIOCSCTTY: u64 = 0x540E;
const TCGETS: u64 = 0x5401;
const TCSETS: u64 = 0x5402;
const FIONREAD: u64 = 0x541B;
const TIOCGPTN: u64 = 0x80045430;
const TIOCSPTLCK: u64 = 0x40045431;
const POLLIN: u16 = 0x0001;
const POLLOUT: u16 = 0x0004;
const POLLERR: u16 = 0x0008;
const POLLHUP: u16 = 0x0010;
const POLLNVAL: u16 = 0x0020;

fn pty_idx_of(fd: u32) -> Option<usize> {
/// ??pty   λ      master/slave fd    ɣ   ??pty      None??
    let slot = current_proc_slot()?;
    match fd_entry(slot, fd as usize).object {
        process::CapObject::PtyMaster(i) => Some(i as usize),
        process::CapObject::PtySlave(i) => Some(i as usize),
        _ => None,
    }
}

fn poll_fd_entry(fd: i32) -> Option<process::CapEntry> {
    if fd < 0 {
        return None;
    }
    let slot = current_proc_slot()?;
    Some(fd_entry(slot, fd as usize))
}

/// pty 引用计数取证：console pty 报 `slave_refs==0` 时，列出所有仍持有它的
/// fd（pid/fd/方向）。用来指认"谁多减了一次引用"或"谁是幽灵持有者"。
fn dump_pty_holders(idx: usize) {
    use core::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 3 {
        return;
    }
    crate::idt::serial_hex_line("[PTY] hup idx=", idx as u64);
    crate::idt::serial_hex_line("[PTY] master_refs=", crate::pty::pty_master_refs(idx) as u64);
    crate::idt::serial_hex_line("[PTY] slave_refs=", crate::pty::pty_slave_refs(idx) as u64);
    // 锁内只**拷贝**，锁外再打印。
    //
    // 原来这里是 `let procs = process::table_locked();` 然后对每个进程的每个
    // fd 连打 4 行串口 —— 等于把最热的 PROCS 按在同步 PIO 上几十毫秒。
    // 现场（0005 §12.11.10）：`no-prompt` 失败恰好停在 `[PTY] stdio pid=6`
    // 这几行中间，之后再无输出，另一核卡在 `PROCS::lock`。
    const MAXROWS: usize = 40;
    let mut rows: [(u64, u64, u64, u64); MAXROWS] = [(0, 0, 0, 0); MAXROWS];
    let mut nrow = 0usize;
    {
        let procs = process::table_locked();
        for p in procs.iter() {
            if matches!(p.state, process::ProcState::Free) {
                continue;
            }
            for (fd, e) in p.caps.iter().enumerate() {
                if nrow >= MAXROWS {
                    break;
                }
                let (hit, master) = match e.object {
                    process::CapObject::PtyMaster(i) => (i as usize == idx, true),
                    process::CapObject::PtySlave(i) => (i as usize == idx, false),
                    _ => (false, false),
                };
                if hit {
                    rows[nrow] = (p.pid as u64, fd as u64, master as u64, 0);
                    nrow += 1;
                }
            }
        }
    }
    for i in 0..nrow {
        let (pid, fd, master, _) = rows[i];
        crate::idt::serial_hex_line("[PTY] holder pid=", pid);
        crate::idt::serial_hex_line("[PTY]  fd=", fd);
        crate::idt::serial_hex_line("[PTY]  master=", master);
    }
    // fd 0/1/2 的**对象类型**（0=None 1=Stdin 2=Stdout 3=File
    // 4=PortRecv 5=PortSend 6=PtyMaster 7=PtySlave 8=Socket…），
    // 用来判断"谁的标准输入已经不是控制台 pty 了"。
    let mut stdio: [(u64, u64, u64, u64); MAXROWS] = [(0, 0, 0, 0); MAXROWS];
    let mut nstd = 0usize;
    {
        let procs = process::table_locked();
        for p in procs.iter() {
            if matches!(p.state, process::ProcState::Free) {
                continue;
            }
            for fd in 0..3usize {
                if nstd >= MAXROWS {
                    break;
                }
                if let Some(e) = p.caps.get(fd) {
                    let kind: u64 = match e.object {
                        process::CapObject::None => 0,
                        process::CapObject::Stdin => 1,
                        process::CapObject::Stdout => 2,
                        process::CapObject::Stderr => 2,
                        process::CapObject::File(_) => 3,
                        process::CapObject::PortRecv(_) => 4,
                        process::CapObject::PortSend(_) => 5,
                        process::CapObject::PtyMaster(_) => 6,
                        process::CapObject::PtySlave(_) => 7,
                        process::CapObject::Socket(_) => 8,
                        process::CapObject::Signal(_) => 9,
                        process::CapObject::TimerFd(_) => 10,
                        _ => 11,
                    };
                    let extra: u64 = match e.object {
                        process::CapObject::PtySlave(i) | process::CapObject::PtyMaster(i) => i as u64,
                        process::CapObject::PortRecv(i) | process::CapObject::PortSend(i) => i as u64,
                        _ => 0,
                    };
                    stdio[nstd] = (p.pid as u64, fd as u64, kind, extra);
                    nstd += 1;
                }
            }
        }
    }
    for i in 0..nstd {
        let (pid, fd, kind, extra) = stdio[i];
        crate::idt::serial_hex_line("[PTY] stdio pid=", pid);
        crate::idt::serial_hex_line("[PTY]  fdidx=", fd);
        crate::idt::serial_hex_line("[PTY]  kind=", kind);
        crate::idt::serial_hex_line("[PTY]  id=", extra);
    }
}

pub(super) fn poll_one(fd: i32, events: u16) -> u16 {
    let entry = match poll_fd_entry(fd) {
        Some(e) if !e.is_free() => e,
        _ => return POLLNVAL,
    };
    let mut revents = 0u16;
    match entry.object {
        process::CapObject::Stdin => {
            if events & POLLIN != 0 && crate::driver::uartchan::pending() != 0 {
                revents |= POLLIN;
            }
        }
        process::CapObject::Stdout | process::CapObject::Stderr => {
            if events & POLLOUT != 0 {
                revents |= POLLOUT;
            }
        }
        process::CapObject::File(vfd) => {
            if vfd < 0 {
                return POLLNVAL;
            }
            if events & POLLIN != 0 && vfs::fd_is_dir(vfd as usize) {
                revents |= POLLIN;
            }
            if events & POLLOUT != 0 {
                revents |= POLLOUT;
            }
        }
        process::CapObject::PortRecv(id) => {
            if events & POLLIN != 0
                && (crate::ipc_port::port_has_message(id)
                    // 流式 port（pipe() 建的就是这种）数据在流缓冲里，
                    // 不在消息队列——只看 port_has_message 永远报不可读，
                    // 读端会一直等到写端关闭（sigrepro / std 双管道实证）。
                    || crate::ipc_port::port_stream_available(id) > 0
                    || crate::ipc_port::port_send_refs(id) == 0)
            {
                revents |= POLLIN;
            }
            if crate::ipc_port::port_send_refs(id) == 0 {
                revents |= POLLHUP;
            }
        }
        process::CapObject::Socket(idx) => {
            // socket fd 可读性 = rx 记录端口有报文;写端 POLLOUT 恒真
            // (UDP 无发送背压;TCP 由 netstack 时序在 M3 细化)。
            if events & POLLIN != 0 && crate::socket::udp_has_record(idx) {
                revents |= POLLIN;
            }
            if events & POLLOUT != 0 {
                revents |= POLLOUT;
            }
        }
        process::CapObject::PortSend(id) => {
            if events & POLLOUT != 0 && crate::ipc_port::port_writable(id) {
                revents |= POLLOUT;
            }
            if crate::ipc_port::port_recv_refs(id) == 0 {
                revents |= POLLERR;
            }
        }
        process::CapObject::Signal(id) => {
            if events & POLLIN != 0 && crate::ipc_signal::signal_count(id) != 0 {
                revents |= POLLIN;
            }
        }
        process::CapObject::PtyMaster(idx) => {
            // 取证：console pty（槽 0）出现 `slave_refs==0` 时，tty 会永远看到
            // POLLIN|POLLHUP 并空转（read 返 EOF 被忽略），而 shell 其实还
            // 活着、就阻塞在同一个 pty 的 slave 读上 —— 说明**引用计数被提前
            // 减到 0**。这里把 refs 与所有持有该 pty 的 fd 打出来，指认漏/多减者。
            if idx as usize == 0 && crate::pty::pty_slave_refs(0) == 0 {
                dump_pty_holders(0);
            }
            if events & POLLIN != 0
                && (crate::pty::pty_master_available(idx as usize) != 0
                    || crate::pty::pty_slave_refs(idx as usize) == 0)
            {
                revents |= POLLIN;
            }
            if crate::pty::pty_slave_refs(idx as usize) == 0 {
                revents |= POLLHUP;
            }
            if events & POLLOUT != 0 && crate::pty::pty_slave_refs(idx as usize) != 0 {
                revents |= POLLOUT;
            }
        }
        process::CapObject::PtySlave(idx) => {
            if events & POLLIN != 0
                && (crate::pty::pty_slave_available(idx as usize) != 0
                    || crate::pty::pty_master_refs(idx as usize) == 0)
            {
                revents |= POLLIN;
            }
            if crate::pty::pty_master_refs(idx as usize) == 0 {
                revents |= POLLHUP;
            }
            if events & POLLOUT != 0 && crate::pty::pty_master_refs(idx as usize) != 0 {
                revents |= POLLOUT;
            }
        }
        process::CapObject::TimerFd(idx) => {
            if events & POLLIN != 0 && crate::timerfd::timerfd_readable(idx as usize, crate::time::now_ns()) {
                revents |= POLLIN;
            }
        }
        _ => {}
    }
    revents
}


fn raw_termios_bytes(t: &crate::pty::Termios) -> [u8; 60] {
    let mut raw = [0u8; 60];
    //    ֣ iflag@0 oflag@4 cflag@8 lflag@12 line@16 cc@17..49 ispeed@52 ospeed@56  repr(C)      4??
    raw[0..4].copy_from_slice(&t.c_iflag.to_le_bytes());
    raw[4..8].copy_from_slice(&t.c_oflag.to_le_bytes());
    raw[8..12].copy_from_slice(&t.c_cflag.to_le_bytes());
    raw[12..16].copy_from_slice(&t.c_lflag.to_le_bytes());
    raw[16] = t.c_line;
    raw[17..49].copy_from_slice(&t.c_cc);
    raw[52..56].copy_from_slice(&t.c_ispeed.to_le_bytes());
    raw[56..60].copy_from_slice(&t.c_ospeed.to_le_bytes());
    raw
}

fn termios_from_raw(raw: &[u8; 60]) -> crate::pty::Termios {
    let mut cc = [0u8; crate::pty::NCCS];
    cc.copy_from_slice(&raw[17..49]);
    crate::pty::Termios {
        c_iflag: u32::from_le_bytes(raw[0..4].try_into().unwrap()),
        c_oflag: u32::from_le_bytes(raw[4..8].try_into().unwrap()),
        c_cflag: u32::from_le_bytes(raw[8..12].try_into().unwrap()),
        c_lflag: u32::from_le_bytes(raw[12..16].try_into().unwrap()),
        c_line: raw[16],
        c_cc: cc,
        c_ispeed: u32::from_le_bytes(raw[52..56].try_into().unwrap()),
        c_ospeed: u32::from_le_bytes(raw[56..60].try_into().unwrap()),
    }
}

pub(super) fn sys_ioctl(fd: u32, request: u64, arg_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    if fd_entry(slot, fd as usize).is_free() {
        return EBADF;
    }
    match request {
        TIOCGWINSZ => {
            if check_user_ptr(arg_ptr, 8).is_err() {
            // 查 pty 默认 winsize；非 pty fd 返回默认 80x25。
                return EFAULT;
            }
            let ws = pty_idx_of(fd).and_then(|i| crate::pty::pty_get_winsize(i))
                .unwrap_or([25, 80, 0, 0]);
            let mut raw = [0u8; 8];
            for (i, v) in ws.iter().enumerate() {
                raw[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
            
            if copy_to_user(arg_ptr, &raw).is_err() {
                return EFAULT;
            }
            0
        }
        TIOCSWINSZ => {
            if check_user_ptr(arg_ptr, 8).is_err() {
            // 写 pty 默认 winsize（仅 pty fd）。
                return EFAULT;
            }
            let idx = match pty_idx_of(fd) {
                Some(i) => i,
                None => return ENOTTY,
            };
            let mut raw = [0u8; 8];
            
            if copy_from_user(arg_ptr, &mut raw).is_err() {
                return EFAULT;
            }
            let mut ws = [0u16; 4];
            for i in 0..4 {
                ws[i] = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
            }
            if !crate::pty::pty_set_winsize(idx, &ws) {
                return EINVAL;
            }
            0
        }
        TIOCGPGRP => {
            if check_user_ptr(arg_ptr, 4).is_err() {
            // 杩斿洖鍓嶅彴 pid锛堜俊鍙峰瓧绗?kill 鐩爣锛涗粎 pty fd锛夈€?
                return EFAULT;
            }
            let idx = match pty_idx_of(fd) {
                Some(i) => i,
                None => return ENOTTY,
            };
            let pid = crate::pty::pty_get_fg_pid(idx);
            
            if copy_to_user(arg_ptr, &(pid as i32).to_le_bytes()).is_err() {
                return EFAULT;
            }
            0
        }
        TCGETS => {
            if check_user_ptr(arg_ptr, 60).is_err() {
            // 查 termios（0 字节，与 forma-libc termios 同构；master/slave 均可）。
                return EFAULT;
            }
            let idx = match pty_idx_of(fd) {
                Some(i) => i,
                None => return ENOTTY,
            };
            let t = crate::pty::pty_get_termios(idx).unwrap_or_else(crate::pty::Termios::default_console);
            
            if copy_to_user(arg_ptr, &raw_termios_bytes(&t)).is_err() {
                return EFAULT;
            }
            0
        }
        TCSETS => {
            if check_user_ptr(arg_ptr, 60).is_err() {
            // 写 termios（0 字节；非法 flag 位由内核 sanitize）。
                return EFAULT;
            }
            let idx = match pty_idx_of(fd) {
                Some(i) => i,
                None => return ENOTTY,
            };
            let mut raw = [0u8; 60];
            
            if copy_from_user(arg_ptr, &mut raw).is_err() {
                return EFAULT;
            }
            let t = termios_from_raw(&raw);
            if !crate::pty::pty_set_termios(idx, &t) {
                return EINVAL;
            }
            0
        }
        FIONREAD => {
            if check_user_ptr(arg_ptr, 4).is_err() {
                return EFAULT;
            }
            let entry = fd_entry(slot, fd as usize);
            let available = match entry.object {
                process::CapObject::Stdin => crate::driver::uartchan::pending(),
                process::CapObject::PortRecv(idx) => crate::ipc_port::port_stream_available(idx as u32),
                process::CapObject::PtyMaster(idx) => crate::pty::pty_master_available(idx as usize),
                process::CapObject::PtySlave(idx) => crate::pty::pty_slave_available(idx as usize),
                _ => 0,
            } as u32;
            
            if copy_to_user(arg_ptr, &available.to_le_bytes()).is_err() {
                return EFAULT;
            }
            0
        }
        TIOCGPTN => {
            if check_user_ptr(arg_ptr, 4).is_err() {
            // 取 pty 默认号（master/slave fd 均可）；arg 指向 int。
                return EFAULT;
            }
            let entry = fd_entry(slot, fd as usize);
            let idx = match entry.object {
                process::CapObject::PtyMaster(i) => i as u32,
                process::CapObject::PtySlave(i) => i as u32,
                _ => return ENOTTY,
            };
            
            if copy_to_user(arg_ptr, &idx.to_le_bytes()).is_err() {
                return EFAULT;
            }
            0
        }
        TIOCSPTLCK => {
            if check_user_ptr(arg_ptr, 4).is_err() {
            // 以 master fd 可调用；arg 指向 int，0 = 解锁，非 0 = 上锁。
                return EFAULT;
            }
            let entry = fd_entry(slot, fd as usize);
            let idx = match entry.object {
                process::CapObject::PtyMaster(i) => i as usize,
                _ => return ENOTTY,
            };
            let mut raw = [0u8; 4];
            
            if copy_from_user(arg_ptr, &mut raw).is_err() {
                return EFAULT;
            }
            let locked = i32::from_le_bytes(raw) != 0;
            let ok = if locked {
                crate::pty::pty_relock(idx)
            } else {
                crate::pty::pty_unlock(idx)
            };
            if !ok {
                return EINVAL;
            }
            0
        }
        TIOCSCTTY => {
            // 登记性成功：FormaOS 的控制终端 = pty 前台 pid + 会话语义，
            // 无需独立"controlling tty"标志位（shadow-utils 会话搭建用）。
            0
        }
        _ => EINVAL,
    }
}

/// poll(2) 单次可提交的 fd 数上限(内核 revents 缓冲 32 项)。
const POLL_MAX_FDS: usize = 32;

/// 标记/清除"有界超时 poll 等待者"(ipc_wait_kind=4)。
/// 键盘输入(feed)据此精确唤醒;kind 0/4 互换,不覆盖别的等待原因。
fn mark_timeout_waiter(on: bool) {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let mut procs = crate::process::table_locked();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
            if on {
                t.ipc_wait_kind = 4;
                t.ipc_wait_id = 0; // poll 语义：任意 fd，不绑端口
            } else if t.ipc_wait_kind == 4 {
                t.ipc_wait_kind = 0;
            }
        }
    }
}

/// 当前线程的 poll 状态读写（有界超时跨 syscall 重放保持用）。
fn poll_state_get() -> (u64, u16) {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let mut procs = crate::process::table_locked();
    procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
        .map(|t| (t.poll_deadline_ns, t.poll_replays))
        .unwrap_or((0, 0))
}

fn poll_state_set(d: u64, replays: u16) {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let mut procs = crate::process::table_locked();
    if let Some(t) = procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
    {
        t.poll_deadline_ns = d;
        t.poll_replays = replays;
    }
}

pub(super) fn sys_poll(fds_ptr: u64, nfds: u32, timeout_ms: i32) -> i32 {
    // 存量修复:此前静默把 nfds 截到 32——超出部分的 fd 既没被轮询,
    // 其 revents 也从不写回,调用方读到的是**陈旧** revents(静默错答)。
    // 内核 revents 缓冲只支持 32 项,超出返 EINVAL(让调用方知道),
    // 而不是给一份半真半假的答案。
    if nfds as usize > POLL_MAX_FDS {
        return EINVAL;
    }
    let count = nfds as usize;
    if count == 0 {
        return 0;
    }
    if check_user_ptr(fds_ptr, (count * 8) as u64).is_err() {
        return EFAULT;
    }
    let mut deadline = if timeout_ms > 0 {
    // P6: 瓒呮椂鏀逛负鍗曡皟绾崇(now_ns),ms 鐩存帴鎹㈢畻銆?
        // 跨重放保持绝对截止（见 Thread::poll_deadline_ns）。
        let (stored, _) = poll_state_get();
        if stored != 0 {
            Some(stored)
        } else {
            let d = crate::time::now_ns().saturating_add(timeout_ms as u64 * 1_000_000);
            poll_state_set(d, 0);
            Some(d)
        }
    } else {
        None
    };
    loop {
        let mut ready = 0i32;
        let mut raw = [[0u8; 8]; 32];
        for i in 0..count {
            
            if copy_from_user(fds_ptr + (i * 8) as u64, &mut raw[i]).is_err() {
                return EFAULT;
            }
            let fd = i32::from_le_bytes([raw[i][0], raw[i][1], raw[i][2], raw[i][3]]);
            let events = u16::from_le_bytes([raw[i][4], raw[i][5]]);
            let revents = poll_one(fd, events);
            raw[i][6..8].copy_from_slice(&revents.to_le_bytes());
            if revents != 0 {
                ready += 1;
            }
        }
        if ready != 0 || timeout_ms == 0 || deadline.map_or(false, |d| crate::time::now_ns() >= d) {
            // 本次 poll 结束：清掉跨重放保持的截止点与重放计数。
            if timeout_ms > 0 {
                poll_state_set(0, 0);
            }
            for i in 0..count {
                
                if copy_to_user(fds_ptr + (i * 8) as u64, &raw[i]).is_err() {
                    return EFAULT;
                }
            }
            return ready;
        }
        // Infinite poll sleeps through the scheduler instead of burning a CPU.
        // The Port and Signal producers already wake kind=3 waiters.
        if timeout_ms < 0 {
            let pid = crate::sched::current_pid();
            let mut procs = crate::process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                    t.ipc_wait_kind = 3;
                    t.ipc_wait_id = 0;
                    t.state = process::ThreadState::Blocked;
                    crate::flight::trace(3, crate::sched::current_pid() as u64);
                }
            }
            drop(procs);
            return block_and_restart_syscall();
        }
        // 有界超时：切片阻塞 + 整条 syscall 重放。
        //
        // 为什么必须重放：sleep_until_deadline 在 syscall 内部不会切换
        // （schedule() 只置 need_resched，切换在 trap 出口），"先算结果、
        // 出口才睡"的实现永远看不见睡眠期间 handler 写入的数据
        // （sigrepro：SIGCHLD handler 往 socketpair 写完，poll 仍返回 0）。
        //
        // 为什么分片（每片 ≤20ms）：唤醒本身有丢唤醒窗口（信号在阻塞判定
        // 与标记 Blocked 之间到达时，唤醒方看到 Running、唤醒列表为空）。
        // 分片后即使这一片白睡，下一片照样回到 trap 出口把挂起信号投递给
        // 用户态 handler，handler 写完重放就看见了——不依赖唤醒可靠。
        // 重放上限 2000 只是活锁兜底（5s 超时 ≈ 250 片，远低于上限）。
        if timeout_ms > 0 {
            // 短超时（控制台 tty 的 poll(10ms) 每秒上百次）走**已验证的老路径**：
            // 睡一次、重扫一次就返回。新机制只用于长超时（真正的"等事件"），
            // 把重放的风险面收敛到 sigrepro/sudo-rs 这类长等场景。
            if timeout_ms <= 50 {
                mark_timeout_waiter(true);
                let rc = super::sys_time::sleep_until_deadline(deadline.unwrap_or(0), 0);
                mark_timeout_waiter(false);
                if rc != 0 {
                    return rc;
                }
                let mut ready2 = 0i32;
                for i in 0..count {
                    if copy_from_user(fds_ptr + (i * 8) as u64, &mut raw[i]).is_err() {
                        return EFAULT;
                    }
                    let fd = i32::from_le_bytes([raw[i][0], raw[i][1], raw[i][2], raw[i][3]]);
                    let events = u16::from_le_bytes([raw[i][4], raw[i][5]]);
                    let revents = poll_one(fd, events);
                    raw[i][6..8].copy_from_slice(&revents.to_le_bytes());
                    if revents != 0 {
                        ready2 += 1;
                    }
                }
                poll_state_set(0, 0);
                for i in 0..count {
                    if copy_to_user(fds_ptr + (i * 8) as u64, &raw[i]).is_err() {
                        return EFAULT;
                    }
                }
                return ready2;
            }
            let (stored, replays) = poll_state_get();
            if replays >= 2000 {
                poll_state_set(0, 0);
                mark_timeout_waiter(false);
                return 0;
            }
            let dl = stored.max(deadline.unwrap_or(0));
            poll_state_set(dl, replays + 1);
            // 入睡前复查（置状态后的第二次机会）。
            if super::sys_signal::has_pending_unignored() {
                mark_timeout_waiter(false);
                return block_and_restart_syscall();
            }
            mark_timeout_waiter(true);
            let now = crate::time::now_ns();
            // 长超时切成 20ms 片：即使丢唤醒，下一片也会回到 trap 出口把
            // 挂起信号投递给 handler。短超时（tty 的 10ms）本身就是一片，
            // 首轮装好定时器后重放不再动定时器堆。
            let slice = dl.min(now.saturating_add(20_000_000));
            let need_arm = replays == 0 || slice < dl;
            let block_dl = if need_arm { slice } else { dl };
            let rc = super::sys_time::sleep_until_deadline_restart(block_dl, need_arm);
            mark_timeout_waiter(false);
            return rc;
        }
        unsafe { core::arch::asm!("sti", options(nomem, nostack)); }
        core::hint::spin_loop();
    }
}

/// pselect：原子安装临时信号掩码 + select。
/// 本内核的信号只在 trap 出口投递，因此「装掩码 → 首次扫描 → 阻塞」之间
/// 没有任何用户态返回点，掩码是真的原子（不是 libsystem 里的两段拼接）。
/// 重放沿用首次保存的原掩码（`Thread::pselect_armed`）。
pub(super) fn sys_pselect(
    nfds: u32,
    read_ptr: u64,
    write_ptr: u64,
    except_ptr: u64,
    timeout_ptr: u64,
    sigmask_ptr: u64,
) -> i32 {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    if sigmask_ptr != 0 {
        if check_user_ptr(sigmask_ptr, 8).is_err() {
            return EFAULT;
        }
        let armed = {
            let procs = crate::process::table_locked();
            procs
                .iter()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                .map(|t| t.pselect_armed)
                .unwrap_or(false)
        };
        if !armed {
            let mut raw = [0u8; 8];
            if copy_from_user(sigmask_ptr, &mut raw).is_err() {
                return EFAULT;
            }
            let never = (1u64 << crate::process::SIGKILL) | (1u64 << crate::process::SIGSTOP);
            let want = u64::from_le_bytes(raw) & !never;
            let mut procs = crate::process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                let old = p.sig_blocked;
                p.sig_blocked = want;
                if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                    t.pselect_saved_mask = old;
                    t.pselect_armed = true;
                }
            }
        }
    }
    let ret = sys_select(nfds, read_ptr, write_ptr, except_ptr, timeout_ptr);
    // 重放返回的是 syscall 号：掩码与原值必须原样保留，下次进入继续用。
    if ret == abi::SYS_PSELECT as i32 {
        return ret;
    }
    // 真正的返回：恢复原掩码。
    {
        let mut procs = crate::process::table_locked();
        let mut restore = None;
        if let Some(t) = procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
        {
            if t.pselect_armed {
                restore = Some(t.pselect_saved_mask);
            }
        }
        if let Some(old) = restore {
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                p.sig_blocked = old;
            }
            if let Some(t) = procs
                .iter_mut()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
            {
                t.pselect_armed = false;
                t.pselect_saved_mask = 0;
            }
        }
    }
    ret
}

pub(super) fn sys_select(
    nfds: u32,
    read_ptr: u64,
    write_ptr: u64,
    except_ptr: u64,
    timeout_ptr: u64,
) -> i32 {
    let count = (nfds as usize).min(64);
    let bytes = 8u64;
    for ptr in [read_ptr, write_ptr, except_ptr] {
        if ptr != 0 && check_user_ptr(ptr, bytes).is_err() {
            return EFAULT;
        }
    }
    if timeout_ptr != 0 && check_user_ptr(timeout_ptr, 16).is_err() {
        return EFAULT;
    }

    let mut timeout_ns = None;
    if timeout_ptr != 0 {
        let mut raw = [0u8; 16];
        
        if copy_from_user(timeout_ptr, &mut raw).is_err() {
            return EFAULT;
        }
        let sec = i64::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ]);
        let nsec = i64::from_le_bytes([
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ]);
        if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
            return EINVAL;
        }
        // P6: timeval → 单调时钟。
        timeout_ns = Some(
            (sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(nsec as u64),
        );
    }
    let read_mask = if read_ptr == 0 {
        0
    } else {
        let mut b = [0u8; 8];
        
        if copy_from_user(read_ptr, &mut b).is_err() {
            return EFAULT;
        }
        u64::from_le_bytes(b)
    };
    let write_mask = if write_ptr == 0 {
        0
    } else {
        let mut b = [0u8; 8];
        
        if copy_from_user(write_ptr, &mut b).is_err() {
            return EFAULT;
        }
        u64::from_le_bytes(b)
    };
    let except_mask = if except_ptr == 0 {
        0
    } else {
        let mut b = [0u8; 8];
        
        if copy_from_user(except_ptr, &mut b).is_err() {
            return EFAULT;
        }
        u64::from_le_bytes(b)
    };
    let start = crate::time::now_ns();
    loop {
        let mut rr = 0u64;
        let mut ww = 0u64;
        let mut xx = 0u64;
        for fd in 0..count {
            let events = if (read_mask >> fd) & 1 != 0 {
                POLLIN
            } else {
                0
            } | if (write_mask >> fd) & 1 != 0 {
                POLLOUT
            } else {
                0
            };
            let revents = poll_one(fd as i32, events);
            if revents & POLLIN != 0 {
                rr |= 1u64 << fd;
            }
            if revents & POLLOUT != 0 {
                ww |= 1u64 << fd;
            }
            if (except_mask >> fd) & 1 != 0 && revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                xx |= 1u64 << fd;
            }
        }
        let ready = (rr | ww | xx).count_ones() as i32;
        let expired =
            timeout_ns.map_or(false, |t| crate::time::now_ns().saturating_sub(start) >= t);
        if ready != 0 || timeout_ns == Some(0) || expired {
            for (ptr, mask) in [(read_ptr, rr), (write_ptr, ww), (except_ptr, xx)] {
                if ptr != 0 {

                    if copy_to_user(ptr, &mask.to_le_bytes()).is_err() {
                        return EFAULT;
                    }
                }
            }
            return ready;
        }
        // 存量修复:NULL timeout(无限等待)此前是 ring 0 里开中断自旋——
        // 烧掉一整个核、永不让出,调用方还可能永远等不到事件。改用与
        // sys_poll 相同的 kind=3 阻塞路径:标记 Blocked 并让出 CPU,
        // 由端口/信号的生产者唤醒后重放本 syscall。
        if timeout_ns.is_none() {
            let pid = crate::sched::current_pid();
            let mut procs = crate::process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                let cur_tid = crate::sched::current_tid();
                if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                    t.ipc_wait_kind = 3;
                    t.ipc_wait_id = 0;
                    t.state = process::ThreadState::Blocked;
                    crate::flight::trace(3, crate::sched::current_pid() as u64);
                }
            }
            drop(procs);
            return block_and_restart_syscall();
        }
        // 有超时但未到期：开中断自旋会烧掉整个核（单核下把整机饿死）。
        // select 目前无调用方，这里保持"置 resched + 让 trap 出口接手"的
        // 保守做法：裸 spin 换成 schedule()（只置标志），不做现场切换。
        crate::sched::schedule();
    }
}
