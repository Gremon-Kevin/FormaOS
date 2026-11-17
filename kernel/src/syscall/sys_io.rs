// sys_io.rs — I/O & file-descriptor management:
//   wake_input_waiters / flush_input_wakes / init_stdio / clone_fd_table / free_fds / pipe / dup / dup2

use super::*;
use crate::ipc_port;

/// 输入到达时置位：进程表锁被占用（IRQ 打断了持锁者），下个 tick 重扫。
///
/// 为什么必须"只 try、不阻塞"（0005 §12.82）：串口 IRQ4 与键盘（xHCI）IRQ
/// 都会走到这里。旧实现用阻塞的 `process::table_locked()`——只要 IRQ 打断了
/// **本核**正在持锁的系统调用（0x81 路径极其频繁），处理器就会自旋等一个
/// 只有等 IRQ 返回才可能释放的锁：整机两个核都停在
/// `SpinLock<Vec<Process>>::lock` 的 `pause` 上（实测 dump：CPU0
/// `lock+0x272`、CPU1 `exc_pf+0x1bc`，两核 IF=0 且都不 HLT）。
static INPUT_WAKE_PENDING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// 唤醒"等 stdin 的线程"与"有界 poll(kind=4)的线程"。**IRQ 上下文专用**：
/// 进程表锁拿不到就推迟，绝不自旋等待；后续唤醒走 `wake_thread_irq_safe`
/// （它自己也会把撞锁的目标寄存到延迟环，由 tick 冲刷）。
///
/// 这两类等待者此前分在两个函数里，但调用点永远成对出现（输入到达），
/// 合并成一次扫描：一把锁、一次遍历。
pub fn wake_input_waiters() {
    if scan_input_waiters().is_none() {
        INPUT_WAKE_PENDING.store(true, core::sync::atomic::Ordering::Relaxed);
    }
}

/// tick 里重试被推迟的输入唤醒（IRQ 上下文）。
pub fn flush_input_wakes() {
    if INPUT_WAKE_PENDING.swap(false, core::sync::atomic::Ordering::Relaxed)
        && scan_input_waiters().is_none()
    {
        INPUT_WAKE_PENDING.store(true, core::sync::atomic::Ordering::Relaxed);
    }
}

/// 扫描 + 唤醒；拿不到进程表返回 `None`（调用方负责稍后重试）。
///
/// 目标收集**不用堆**：IRQ 上下文分配内存会去抢分配器锁，若被打断的正是
/// `malloc` 内部，就换一把锁死锁。固定数组 + 溢出重试足够（控制台只有
/// 一个 tty，16 个等待者远超实际）。
fn scan_input_waiters() -> Option<()> {
    use process::{ProcState, ThreadState};
    let mut targets = [(0u32, 0u32); 16];
    let mut overflow = false;
    let n = process::try_with_table(|procs| {
        let mut n = 0usize;
        for p in procs.iter_mut() {
            if matches!(
                p.state,
                ProcState::Free | ProcState::Exiting | ProcState::Zombie
            ) {
                continue;
            }
            let mut woke = false;
            for t in p.threads.iter_mut() {
                if t.state != ThreadState::Blocked {
                    continue;
                }
                let stdin = t.stdin_waiting;
                let poll = t.ipc_wait_kind == 4;
                if !stdin && !poll {
                    continue;
                }
                if n >= targets.len() {
                    // 记不下就**不清标记**：下个 tick 重扫时还会看到它。
                    overflow = true;
                    continue;
                }
                t.stdin_waiting = false;
                if poll {
                    t.ipc_wait_kind = 0;
                }
                targets[n] = (p.pid, t.tid);
                n += 1;
                woke = true;
            }
            if woke && p.state == ProcState::Sleeping {
                p.state = ProcState::Running;
            }
        }
        n
    })?;
    if overflow {
        INPUT_WAKE_PENDING.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    for (pid, tid) in targets.iter().take(n) {
        crate::sched::wake_thread_irq_safe(*pid, *tid);
    }
    Some(())
}

/// pointer_poll():取 "usbmouse" 环最新绝对定位报表并渲染内核指针覆盖层。
/// devmgr 每 10ms 进程上下文调用——渲染含 framebuffer 像素写,IRQ 禁入
/// (与卷对账同款纪律)。无新报表/无帧缓冲时零成本返回。
pub(super) fn sys_pointer_poll() -> i32 {
    // UCR 接管后 tty 负责消费 usbmouse 环;这里只 peek 并画内核指针,
    // 不推进 head,避免把鼠标报表抢走。
    if crate::vga::takeover_active() {
        if let Some((ax, ay, _btn)) = crate::driver::hidmouse::peek_latest() {
            crate::vga::pointer_poll(ax as u32, ay as u32);
        }
        return 0;
    }
    if let Some((ax, ay, _btn)) = crate::driver::hidmouse::latest() {
        crate::vga::pointer_poll(ax as u32, ay as u32);
    }
    0
}

pub fn init_stdio(proc_slot: usize) -> Result<(), &'static str> {
    let mut procs = process::table_locked();
    if procs[proc_slot].caps.try_reserve(3).is_err() {
        return Err("out of memory");
    }
    procs[proc_slot].caps.resize_with(3, CapEntry::free);
    procs[proc_slot].caps[0] = CapEntry {
        object: CapObject::Stdin,
        rights: process::CAP_READ | process::CAP_DUP,
    };
    procs[proc_slot].caps[1] = CapEntry {
        object: CapObject::Stdout,
        rights: process::CAP_WRITE | process::CAP_DUP,
    };
    procs[proc_slot].caps[2] = CapEntry {
        object: CapObject::Stderr,
        rights: process::CAP_WRITE | process::CAP_DUP,
    };
    Ok(())
}

/// fd 条目被复制到另一个 fd/fork 时对引用计数对象 addref。
/// File/PortRecv/PortSend/PtyMaster/PtySlave/TimerFd 计数；
/// Signal/ShmRegion/Namespace 继承但不在此计数
/// （sys_fork 额外对 Signal/ShmRegion/Namespace addref）。
pub(super) fn cap_dup(obj: &CapObject) {
    match obj {
        CapObject::File(vfd) => {
            if *vfd >= 0 {
                let _ = vfs::dup(*vfd as usize);
            }
        }
        CapObject::PortRecv(id) => crate::ipc_port::port_recv_addref(*id),
        CapObject::PortSend(id) => crate::ipc_port::port_send_addref(*id),
        CapObject::PtyMaster(idx) => crate::pty::pty_master_addref(*idx as usize),
        CapObject::PtySlave(idx) => crate::pty::pty_slave_addref(*idx as usize),
        // 存量修复:TimerFd 此前不计数——fork 子进程退出会销毁父进程的
        // timer 槽位(slot ABA,槽位复用后父 cap 指向别人的 timer)。
        CapObject::TimerFd(idx) => crate::timerfd::timerfd_addref(*idx as usize),
        CapObject::Socket(idx) => crate::socket::socket_addref(*idx),
        CapObject::Sandbox(id) => crate::security::sandbox::addref(*id),
        _ => {}
    }
}

/// fd 条目被关闭（dup2 覆盖 / 进程退出 / cap_close）时释放其内核对象。
pub(super) fn cap_close(obj: &CapObject) {
    match obj {
        CapObject::None
        | CapObject::Stdin
        | CapObject::Stdout
        | CapObject::Stderr => {}
        CapObject::File(vfd) => {
            if *vfd >= 0 {
                // 存量修复:close 时释放该 fd 上的 flock(2) 锁。
                super::sys_fs::flock_release_vfd(*vfd as usize);
                let _ = vfs::close(*vfd as usize);
            }
        }
        CapObject::PortRecv(id) => crate::ipc_port::port_close_recv(*id),
        CapObject::PortSend(id) => crate::ipc_port::port_close_send(*id),
        CapObject::PtyMaster(idx) => crate::pty::pty_close_master(*idx as usize, false),
        CapObject::PtySlave(idx) => crate::pty::pty_close_slave(*idx as usize, false),
        CapObject::TimerFd(idx) => crate::timerfd::timerfd_close(*idx as usize),
        CapObject::Signal(id) => crate::ipc_signal::signal_close(*id),
        CapObject::ShmRegion(id) => crate::ipc_shm::shm_close(*id),
        CapObject::Mq(id) => crate::ipc_mq::mq_close(*id),
        CapObject::Namespace(id) => crate::ipc_namespace::ns_close(*id),
        CapObject::Socket(idx) => crate::socket::socket_close(*idx),
        CapObject::Sandbox(id) => crate::security::sandbox::close(*id),
    }
}

pub fn clone_fd_table(parent_slot: usize, child_slot: usize) {
    let parent_caps = process::table_locked()[parent_slot].caps.clone();
    {
        let mut procs = process::table_locked();
        procs[child_slot].caps = parent_caps.clone();
    }
    for e in &parent_caps {
        cap_dup(&e.object);
    }
}

pub fn free_fds(proc_slot: usize) {
    // POSIX 记录锁：进程退出释放其全部锁（与 fd 清理同一清理点）。
    let pid = process::table_locked()[proc_slot].pid;
    crate::vfs::release_pid_locks(pid);
    // flock(2)：进程退出释放其全部锁（存量修复，见 flock_release_pid）。
    super::sys_fs::flock_release_pid(pid);
    let caps = process::table_locked()[proc_slot].caps.clone();
    {
        let mut procs = process::table_locked();
        procs[proc_slot].caps.clear();
    }
    for e in &caps {
        cap_close(&e.object);
    }
}

pub(super) fn sys_pipe(pipefd_ptr: u64) -> i32 {
    if check_user_ptr(pipefd_ptr, 8).is_err() {
        return EFAULT;
    }
    let idx = match ipc_port::port_create_with_class(ipc_port::RtClass::Control) {
        Some(i) => {
            if ipc_port::port_setopt(i, ipc_port::PORT_OPT_STREAM).is_err() {
                ipc_port::port_close_recv(i);
                ipc_port::port_close_send(i);
                return ENOSPC;
            }
            i as u64
        }
        None => return ENOSPC,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let rfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            ipc_port::port_close_recv(idx as u32);
            ipc_port::port_close_send(idx as u32);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        rfd,
        CapEntry {
            object: CapObject::PortRecv(idx as u32),
            rights: process::CAP_READ | process::CAP_DUP,
        },
    );

    let wfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            set_fd_entry(slot, rfd, CapEntry::free());
            ipc_port::port_close_recv(idx as u32);
            ipc_port::port_close_send(idx as u32);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        wfd,
        CapEntry {
            object: CapObject::PortSend(idx as u32),
            rights: process::CAP_WRITE | process::CAP_DUP,
        },
    );

    if copy_to_user(pipefd_ptr, &(rfd as i32).to_le_bytes()).is_err()
        || copy_to_user(pipefd_ptr + 4, &(wfd as i32).to_le_bytes()).is_err()
    {
        set_fd_entry(slot, rfd, CapEntry::free());
        set_fd_entry(slot, wfd, CapEntry::free());
        ipc_port::port_close_recv(idx as u32);
        ipc_port::port_close_send(idx as u32);
        return EFAULT;
    }
    0
}

pub(super) fn sys_dup(oldfd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let src = fd_entry(slot, oldfd as usize);
    if src.is_free() {
        return EBADF;
    }
    if src.rights & process::CAP_DUP == 0 {
        return EPERM;
    }
    let newfd = match alloc_fd(slot) {
        Some(fd) => fd,
        None => return EMFILE,
    };
    set_fd_entry(slot, newfd, src.clone());
    cap_dup(&src.object);
    // POSIX:dup 出的新描述符不继承 FD_CLOEXEC。
    fd_set_cloexec_bit(slot, newfd, false);
    newfd as i32
}

pub(super) fn sys_dup2(oldfd: u32, newfd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let src = fd_entry(slot, oldfd as usize);
    if src.is_free() {
        return EBADF;
    }
    if src.rights & process::CAP_DUP == 0 {
        return EPERM;
    }
    if oldfd == newfd {
        return newfd as i32;
    }
    // POSIX: newfd must be below RLIMIT_NOFILE (and the kernel hard limit).
    if newfd as usize >= super::sys_resource::nofile_limit(slot) {
        return EBADF;
    }
    // close newfd if occupied
    //
    // 顺序：先 dup 源、再安装、最后关目标。旧实现先 `cap_close(dst)` 再
    // `cap_dup(src)`：当 newfd 与 oldfd 指向同一对象且引用计数为 1 时
    // （login 的 dup2(sfd, 0) 在 fd 0 已是同一 pty 时就会发生），先关会让
    // 对象在中途被释放，随后的 cap_dup 因为 `used==false` 变成空操作，
    // 结果装上一个指向已释放 pty 的 cap —— slave_refs 归 0、tty 收到
    // POLLHUP、登录会话永久卡死。
    let dst = fd_entry(slot, newfd as usize);
    cap_dup(&src.object);
    if !set_fd_entry(slot, newfd as usize, src.clone()) {
        cap_close(&src.object);
        return EMFILE;
    }
    cap_close(&dst.object);
    // POSIX:dup2 的新描述符不继承 FD_CLOEXEC(std spawn 的 stdio 重定向
    // 依赖此语义,否则 exec 时把刚 dup2 的 stdout 一并关闭)。
    fd_set_cloexec_bit(slot, newfd as usize, false);
    newfd as i32
}
