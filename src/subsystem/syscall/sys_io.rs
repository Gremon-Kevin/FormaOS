// sys_io.rs — I/O & file-descriptor management:
//   wake_stdin_readers / init_stdio / clone_fd_table / free_fds / pipe / dup / dup2

use super::*;

/// Called from IRQ1 (keyboard) handler: wake every thread that is Blocked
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
            for t in p.threads.iter_mut() {
                if t.stdin_waiting && t.state == ThreadState::Blocked {
                    t.stdin_waiting = false;
                    targets.push((p.pid, t.tid));
                }
            }
            if p.state == ProcState::Sleeping {
                p.state = ProcState::Running;
            }
        }
    }
    for (pid, tid) in targets {
        crate::sched::wake_thread(pid, tid);
    }
}

pub fn init_stdio(proc_slot: usize) -> Result<(), &'static str> {
    let mut procs = process::table_locked();
    if procs[proc_slot].caps.try_reserve(3).is_err() {
        return Err("out of memory");
    }
    procs[proc_slot].caps.resize_with(3, CapEntry::free);
    procs[proc_slot].caps[0] = CapEntry {
        object: CapObject::Stdin,
        rights: process::CAP_READ,
    };
    procs[proc_slot].caps[1] = CapEntry {
        object: CapObject::Stdout,
        rights: process::CAP_WRITE,
    };
    procs[proc_slot].caps[2] = CapEntry {
        object: CapObject::Stderr,
        rights: process::CAP_WRITE,
    };
    Ok(())
}

pub fn clone_fd_table(parent_slot: usize, child_slot: usize) {
    let parent_caps = process::table_locked()[parent_slot].caps.clone();
    {
        let mut procs = process::table_locked();
        procs[child_slot].caps = parent_caps.clone();
    }
    for e in parent_caps {
        match e.object {
            CapObject::File(vfd) => {
                if vfd >= 0 {
                    let _ = vfs::dup(vfd as usize);
                }
            }
            CapObject::PipeRead(idx) => pipe::pipe_add_reader(idx as u32),
            CapObject::PipeWrite(idx) => pipe::pipe_add_writer(idx as u32),
            CapObject::PtyMaster(idx) => crate::pty::pty_master_addref(idx as usize),
            CapObject::PtySlave(idx) => crate::pty::pty_slave_addref(idx as usize),
            _ => {}
        }
    }
}

pub fn free_fds(proc_slot: usize) {
    let caps = process::table_locked()[proc_slot].caps.clone();
    {
        let mut procs = process::table_locked();
        procs[proc_slot].caps.clear();
    }
    for e in caps {
        match e.object {
            CapObject::None
            | CapObject::Stdin
            | CapObject::Stdout
            | CapObject::Stderr => {}
            CapObject::File(vfd) => {
                if vfd >= 0 {
                    let _ = vfs::close(vfd as usize);
                }
            }
            CapObject::PipeRead(idx) => pipe::pipe_close_read(idx as u32),
            CapObject::PipeWrite(idx) => pipe::pipe_close_write(idx as u32),
            CapObject::PtyMaster(idx) => crate::pty::pty_close_master(idx as usize),
            CapObject::PtySlave(idx) => crate::pty::pty_close_slave(idx as usize),
            CapObject::TimerFd(idx) => crate::timerfd::timerfd_close(idx as usize),
            CapObject::PortSend(id) => {
                crate::ipc_port::port_close_send(id);
            }
            CapObject::PortRecv(id) => {
                crate::ipc_port::port_close_recv(id);
                crate::ipc_port::port_close_send(id);
            }
            CapObject::Signal(id) => crate::ipc_signal::signal_close(id),
            CapObject::ShmRegion(id) => {
                crate::ipc_shm::shm_close(id);
            }
            CapObject::Namespace(id) => crate::ipc_namespace::ns_close(id),
        }
    }
}

pub(super) fn sys_pipe(pipefd_ptr: u64) -> i32 {
    if check_user_ptr(pipefd_ptr, 8).is_err() {
        return EFAULT;
    }
    let idx = match pipe::pipe_create() {
        Ok(i) => i,
        Err(_) => return ENOSPC,
    };
    let slot = current_proc_slot();
    let rfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            pipe::pipe_close_read(idx as u32);
            pipe::pipe_close_write(idx as u32);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        rfd,
        CapEntry {
            object: CapObject::PipeRead(idx as usize),
            rights: process::CAP_READ | process::CAP_DUP,
        },
    );

    let wfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            set_fd_entry(slot, rfd, CapEntry::free());
            pipe::pipe_close_read(idx as u32);
            pipe::pipe_close_write(idx as u32);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        wfd,
        CapEntry {
            object: CapObject::PipeWrite(idx as usize),
            rights: process::CAP_WRITE | process::CAP_DUP,
        },
    );

    unsafe {
        if copy_to_user(pipefd_ptr, &(rfd as i32).to_le_bytes()).is_err()
            || copy_to_user(pipefd_ptr + 4, &(wfd as i32).to_le_bytes()).is_err()
        {
            set_fd_entry(slot, rfd, CapEntry::free());
            set_fd_entry(slot, wfd, CapEntry::free());
            pipe::pipe_close_read(idx as u32);
            pipe::pipe_close_write(idx as u32);
            return EFAULT;
        }
    }
    0
}

pub(super) fn sys_dup(oldfd: u32) -> i32 {
    let slot = current_proc_slot();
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
    match src.object {
        CapObject::File(vfd) => {
            if vfd >= 0 {
                let _ = vfs::dup(vfd as usize);
            }
        }
        CapObject::PipeRead(idx) => pipe::pipe_add_reader(idx as u32),
        CapObject::PipeWrite(idx) => pipe::pipe_add_writer(idx as u32),
        CapObject::PtyMaster(idx) => crate::pty::pty_master_addref(idx as usize),
        CapObject::PtySlave(idx) => crate::pty::pty_slave_addref(idx as usize),
        _ => {}
    }
    newfd as i32
}

pub(super) fn sys_dup2(oldfd: u32, newfd: u32) -> i32 {
    let slot = current_proc_slot();
    let src = fd_entry(slot, oldfd as usize);
    if src.is_free() {
        return EBADF;
    }
    if oldfd == newfd {
        return newfd as i32;
    }
    // close newfd if occupied
    let dst = fd_entry(slot, newfd as usize);
    match dst.object {
        CapObject::None
        | CapObject::Stdin
        | CapObject::Stdout
        | CapObject::Stderr => {}
        CapObject::File(vfd) => {
            if vfd >= 0 {
                let _ = vfs::close(vfd as usize);
            }
        }
        CapObject::PipeRead(i) => pipe::pipe_close_read(i as u32),
        CapObject::PipeWrite(i) => pipe::pipe_close_write(i as u32),
        CapObject::PtyMaster(i) => crate::pty::pty_close_master(i as usize),
        CapObject::PtySlave(i) => crate::pty::pty_close_slave(i as usize),
        CapObject::TimerFd(i) => crate::timerfd::timerfd_close(i as usize),
        CapObject::PortSend(id) => crate::ipc_port::port_close_send(id),
        CapObject::PortRecv(id) => {
            crate::ipc_port::port_close_recv(id);
            crate::ipc_port::port_close_send(id);
        }
        CapObject::Signal(id) => crate::ipc_signal::signal_close(id),
        CapObject::ShmRegion(id) => crate::ipc_shm::shm_close(id),
        CapObject::Namespace(id) => crate::ipc_namespace::ns_close(id),
    }
    set_fd_entry(slot, newfd as usize, src.clone());
    match src.object {
        CapObject::File(vfd) => {
            if vfd >= 0 {
                let _ = vfs::dup(vfd as usize);
            }
        }
        CapObject::PipeRead(idx) => pipe::pipe_add_reader(idx as u32),
        CapObject::PipeWrite(idx) => pipe::pipe_add_writer(idx as u32),
        CapObject::PtyMaster(idx) => crate::pty::pty_master_addref(idx as usize),
        CapObject::PtySlave(idx) => crate::pty::pty_slave_addref(idx as usize),
        _ => {}
    }
    newfd as i32
}
