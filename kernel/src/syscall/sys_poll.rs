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

/// 清除"有界超时 poll 等待者"(ipc_wait_kind=4)。只清 4，不覆盖别的
/// 等待原因；键盘输入(feed)据此精确唤醒。
fn clear_timeout_waiter() {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let mut procs = crate::process::table_locked();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
            if t.ipc_wait_kind == 4 {
                t.ipc_wait_kind = 0;
            }
        }
    }
}

/// 当前线程跨 syscall 重放保持的 poll 绝对截止点。
fn poll_deadline_get() -> u64 {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let mut procs = crate::process::table_locked();
    procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
        .map(|t| t.poll_deadline_ns)
        .unwrap_or(0)
}

fn poll_deadline_set(d: u64) {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let mut procs = crate::process::table_locked();
    if let Some(t) = procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
    {
        t.poll_deadline_ns = d;
    }
}

/// 双检：扫描用户 pollfd 是否有任一就绪（不写回 revents）。
/// 拷贝失败返回 true，让调用方回到外层扫描并按其 EFAULT 处理。
fn poll_scan_ready(fds_ptr: u64, count: usize) -> bool {
    for i in 0..count {
        let mut b = [0u8; 8];
        if copy_from_user(fds_ptr + (i * 8) as u64, &mut b).is_err() {
            return true;
        }
        let fd = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let events = u16::from_le_bytes([b[4], b[5]]);
        if poll_one(fd, events) != 0 {
            return true;
        }
    }
    false
}

/// 撤销一次 poll 完成槽等待，并归还槽位（不改 pollfd）。
fn poll_wait_clear(pid: u32, tid: u32, token: u64) {
    crate::timer::cancel_for(pid, tid);
    {
        let mut procs = crate::process::table_locked();
        if let Some(t) = procs
            .iter_mut()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
        {
            if t.pending_completion == token {
                t.pending_completion = 0;
                t.sleep_until = 0;
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                if matches!(
                    t.state,
                    process::ThreadState::Blocked | process::ThreadState::Runnable
                ) {
                    // 自唤醒回到 Running 必须带本核属主（否则幽灵态）。
                    crate::sched::resume_current(t, pid, 12);
                }
            }
        }
    }
    crate::completion::free(token);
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
        // 以 EFAULT 结束、不会重放：跨重放截止点必须清（否则本线程下一次
        // poll 会拿这个旧 deadline 立即返回 0）。
        poll_deadline_set(0);
        return EFAULT;
    }
    // 进入本 syscall 时线程正在 Running：清掉上一轮可能残留的 poll 等待
    // 原因（上一轮如果以 EFAULT 退出就不会走到完成分支）。真正阻塞前会
    // 重新置 4；跨重放的截止点（poll_deadline_ns）**不能**在这里清。
    clear_timeout_waiter();
    let deadline = if timeout_ms > 0 {
    // P6: 瓒呮椂鏀逛负鍗曡皟绾崇(now_ns),ms 鐩存帴鎹㈢畻銆?
        // 跨重放保持绝对截止（见 Thread::poll_deadline_ns）。
        let stored = poll_deadline_get();
        if stored != 0 {
            Some(stored)
        } else {
            let d = crate::time::now_ns().saturating_add(timeout_ms as u64 * 1_000_000);
            poll_deadline_set(d);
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
                poll_deadline_set(0);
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
            // 本次 poll 结束：清掉跨重放保持的截止点、重放计数和等待原因。
            // kind 必须在这里清：它在整个 Blocked 窗口内为 4（见下方有界
            // 超时分支），若留给下一次等待，端口生产者会把这个已经不在
            // poll 里的线程当成 poll 等待者去唤醒（并把它的 sleep_until
            // 清零、定时器撤销）。
            if timeout_ms > 0 {
                poll_deadline_set(0);
                clear_timeout_waiter();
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
        // 有界超时：完成槽等待。timer/信号在事件源只 complete，不重放；
        // 端口/键盘的就绪唤醒只把线程重新入队，由调度出口重放本 syscall
        // 重新扫描 pollfd（readiness 不是单值结果）。
        if timeout_ms > 0 {
            let pid = crate::sched::current_pid();
            let tid = crate::sched::current_tid();
            let dl = deadline.unwrap_or_else(|| crate::time::now_ns());
            // 超时返回路径不经过下面那段“写回 revents”，先把本轮全零的
            // revents 落盘，保证完成槽直接返回用户时 pollfd 是干净的。
            for i in 0..count {
                if copy_to_user(fds_ptr + (i * 8) as u64, &raw[i]).is_err() {
                    poll_deadline_set(0);
                    return EFAULT;
                }
            }
            let Some(token) =
                crate::completion::alloc(crate::completion::KIND_POLL, pid, tid)
            else {
                poll_deadline_set(0);
                return ENOMEM;
            };
            {
                let mut procs = crate::process::table_locked();
                if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                    if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                        t.ipc_wait_kind = 4;
                        t.ipc_wait_id = 0;
                        t.state = process::ThreadState::Blocked;
                        t.sleep_until = dl;
                        t.pending_completion = token;
                        crate::timer::cancel_for(pid, tid);
                        crate::timer::add(dl, pid, tid);
                    }
                }
            }
            crate::sched::arm_timer_deadline_ns(dl);
            // 双检：登记完等待后再扫一遍用户 pollfd。端口写入若发生在
            // “首次扫描”和“置 Blocked”之间，生产者会看到 Running 而不
            // 唤醒；这里当场发现就撤销等待、回外层重扫。
            if poll_scan_ready(fds_ptr, count) {
                crate::sched::rq_remove_all(pid, tid);
                poll_wait_clear(pid, tid, token);
                continue;
            }
            loop {
                crate::sched::yield_current();
                if let Some(r) = crate::completion::try_take(token) {
                    crate::sched::rq_remove_all(pid, tid);
                    poll_wait_clear(pid, tid, token);
                    poll_deadline_set(0);
                    return r as i32;
                }
                // **必须自己再查一次截止点**：完成槽依赖定时器到期时
                // `completion::complete`，可唤醒/完成偶发丢失时这个内层循环
                // 没有任何出口（现场：tty 的 10ms poll 卡 8s 以上，输入停摆）。
                // 有界 poll 的语义是"最多等 timeout"，到点就直接超时返回；
                // 槽位与定时器一并撤销，绝不能无限等一个已经错过的唤醒。
                if crate::time::now_ns() >= dl {
                    crate::sched::rq_remove_all(pid, tid);
                    poll_wait_clear(pid, tid, token);
                    poll_deadline_set(0);
                    return 0;
                }
            }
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
