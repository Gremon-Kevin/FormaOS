// sys_io.rs — I/O & file-descriptor management:
//   wake_stdin_readers / init_stdio / clone_fd_table / free_fds / pipe / dup / dup2

use super::*;
use crate::ipc_port;

/// Called from the keyboard input path (kbdout::feed): wake every thread that is Blocked
/// waiting for stdin input so it can retry sys_read.
///
/// 修复：旧实现把「所有进程的所有 Blocked 线程」无条件置 Runnable 且不入
/// 队——键盘中断随时触发，waitpid/睡眠中的无关线程被假唤醒成
/// "Runnable 但不在 runqueue"的丢失态，导致永久挂死。现在只唤醒显式
/// 标记 stdin_waiting 的线程，并经 sched::wake_thread 入队目标核 + 跨核
/// IPI（唤醒必入队铁律）。
pub fn wake_stdin_readers() {
    use process::{ProcState, ThreadState};
    let mut targets = alloc::vec::Vec::new();
    {
        let mut procs = process::table_locked();
        for p in procs.iter_mut() {
            if matches!(
                p.state,
                ProcState::Free | ProcState::Exiting | ProcState::Zombie
            ) {
                continue;
            }
            let mut woke = false;
            for t in p.threads.iter_mut() {
                if t.stdin_waiting && t.state == ThreadState::Blocked {
                    t.stdin_waiting = false;
                    targets.push((p.pid, t.tid));
                    woke = true;
                }
            }
            if woke && p.state == ProcState::Sleeping {
                p.state = ProcState::Running;
            }
        }
    }
    for (pid, tid) in targets {
        crate::sched::wake_thread(pid, tid);
    }
}

/// 控制台输入到达时唤醒"有界超时 poll/select"等待者(kind=4)。
///
/// 背景:tty 用 `poll(master, stdin, 10ms)` 等输出,同时把 kbdout 共享环
/// 当第三路输入源——共享环没有 poll 语义,键盘事件唤不醒等待者,只能等
/// 超时到点才被消费。单核 TCG 下实测每字符固定多付一次超时睡眠,表现
/// 为"打一个字顿一下"。这里在键盘 IRQ 路径把 kind=4 的等待者叫醒:
/// poll 提前返回 → 调用方(rescan 后没就绪会**继续睡到原 deadline**)回
/// 环顶抽一次 kbdout,输入延迟从 ~10ms 降到一次调度往返。
///
/// IRQ 安全:与 wake_stdin_readers 同一纪律——只拿进程表自旋锁、用栈上
/// 固定数组收起目标、出了锁再 wake_thread。bounded 8 个足够(控制台只有
/// 一个 tty),多出来的下一个 tick 兜底。
pub fn wake_poll_waiters() {
    use process::{ProcState, ThreadState};
    let mut targets = [(0u32, 0u32); 8];
    let mut n = 0usize;
    {
        let mut procs = process::table_locked();
        for p in procs.iter_mut() {
            if matches!(
                p.state,
                ProcState::Free | ProcState::Exiting | ProcState::Zombie
            ) {
                continue;
            }
            for t in p.threads.iter_mut() {
                if t.ipc_wait_kind == 4 && t.state == ThreadState::Blocked {
                    t.ipc_wait_kind = 0;
                    if n < targets.len() {
                        targets[n] = (p.pid, t.tid);
                        n += 1;
                    }
                }
            }
        }
    }
    for (pid, tid) in targets.iter().take(n) {
        crate::sched::wake_thread(*pid, *tid);
    }
}

/// pointer_poll():取 "usbmouse" 环最新绝对定位报表并渲染内核指针覆盖层。
/// devmgr 每 10ms 进程上下文调用——渲染含 framebuffer 像素写,IRQ 禁入
/// (与卷对账同款纪律)。无新报表/无帧缓冲时零成本返回。
pub(super) fn sys_pointer_poll() -> i32 {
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
