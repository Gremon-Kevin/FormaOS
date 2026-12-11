// sys_ipc.rs — IPC syscall implementations (320-343)
//
// Syscall numbers(以 abi/src/lib.rs 为准):
//   768  port_create(rt_class) -> cap_fd
//   769  port_send(cap_fd, msg_ptr, msg_len, caps_ptr, caps_len) -> i32
//   770  port_recv(cap_fd, msg_ptr, msg_len, caps_ptr, caps_len) -> i32
//   772  port_tryrecv(cap_fd, msg_ptr, msg_len) -> i32
//   688  signal_create(init_count) -> cap_fd
//   689  signal_post(cap_fd) -> i32
//   690  signal_wait(cap_fd) -> i32
//   691  signal_trywait(cap_fd) -> i32
//   641  shm_create(size) -> cap_fd
//   645  shm_map(cap_fd) -> u64
//   647  shm_unmap(cap_fd) -> i32
//   643  shm_get_attrs(cap_fd, out_ptr) -> i32
//   646  shm_resize(cap_fd, new_size) -> i32
//   784  ns_create(name_ptr) -> cap_fd
//   785  ns_register(ns_cap, port_cap_fd) -> i32
//   788  ns_lookup(name_ptr, out_cap_ptr) -> i32
//   790  ns_list(buf_ptr, buf_len) -> i32
//   787  ns_unregister(ns_cap) -> i32
//   850  cap_close(cap_fd) -> i32
//   849  cap_clone(cap_fd) -> new_cap_fd
//   856  cap_get_type(cap_fd) -> i32
//   774  port_setopt(cap_fd, opt) -> i32
//   773  port_accept(cap_fd, out_ptr) -> i32
//   771  port_poll(cap_fd) -> i32

use super::{
    block_and_restart_syscall, check_user_ptr, copy_from_user, copy_to_user, copy_user_str, current_proc_slot,
    EAGAIN, EBADF, EFAULT, EINVAL, ENOENT, ENOMEM, EPERM, EMSGSIZE, ESRCH,
};
use crate::{ipc_namespace, ipc_port, ipc_shm, ipc_signal, process, sched};
use process::{CapEntry, CapObject, CAP_DUP, CAP_MAP, CAP_READ, CAP_TRANSFER, CAP_WRITE};

// -----------------------------------------------------------------------
// Capability table helpers
// -----------------------------------------------------------------------

pub(super) fn alloc_cap(slot: usize) -> Option<usize> {
    // 存量修复:返回空位但不占位——addref 与 set_cap_entry 之间有让点时,
    // 两线程并发 cap_clone/lookup 会拿到同一个 cap 号(后者覆盖前者)。
    // 现以保留位(reserved)原子占位:is_free 槽先置 RESERVED,fill_cap
    // 再写入真对象。CapEntry 无 reserved 态 → 用 fd_entry 同款思路:在
    // 返回前即写入一个"占位但不完整"的条目由调用方 set_cap_entry 覆盖。
    // 由于 set_cap_entry 与本函数同持表锁、中间让点在 addref 处,占位
    // 语义用 rights=0 的有效条目表示(reserved 权限位不存在,0 权限即
    // 不可用),调用方随后覆盖。
    let mut procs = process::table_locked();
    let max = procs[slot].sandbox.max_fds;
    if max != 0 {
        // max_fds counts additional descriptors, excluding stdio (0/1/2).
        let used = procs[slot]
            .caps
            .iter()
            .skip(3)
            .filter(|e| !e.is_free())
            .count();
        if used >= max as usize {
            return None;
        }
    }
    let nofile = {
        let limit = procs[slot].rlimits[abi::resource::RLIMIT_NOFILE as usize].cur;
        if limit == abi::resource::RLIM_INFINITY {
            crate::syscall::FD_LIMIT
        } else {
            (limit as usize).min(crate::syscall::FD_LIMIT)
        }
    };
    let scan = procs[slot].caps.len().min(nofile);
    if let Some(i) = procs[slot].caps[3.min(scan)..scan]
        .iter()
        .position(|e| e.is_free())
        .map(|i| i + 3.min(scan))
    {
        procs[slot].caps[i] = CapEntry {
            object: process::CapObject::None,
            rights: 0,
        };
        return Some(i);
    }
    if procs[slot].caps.len() >= nofile {
        return None;
    }
    procs[slot].caps.try_reserve(1).ok()?;
    procs[slot].caps.push(CapEntry {
        object: process::CapObject::None,
        rights: 0,
    });
    Some(procs[slot].caps.len() - 1)
}

/// `cap_fd` 若是接收端口，返回其 port id（唯一入口，供 sys_udrv 端口模式用）。
pub(super) fn cap_recv_port(slot: usize, cap_fd: u32) -> Option<u32> {
    match cap_entry(slot, cap_fd as usize).object {
        CapObject::PortRecv(id) => Some(id),
        _ => None,
    }
}

pub(super) fn cap_entry(slot: usize, cap: usize) -> CapEntry {
    process::table_locked()[slot]
        .caps
        .get(cap)
        .cloned()
        .unwrap_or_else(CapEntry::free)
}

pub(super) fn set_cap_entry(slot: usize, cap: usize, entry: CapEntry) {
    let mut procs = process::table_locked();
    let len = procs[slot].caps.len();
    if cap >= len {
        if procs[slot].caps.try_reserve(cap + 1 - len).is_err() {
            return;
        }
        procs[slot].caps.resize_with(cap + 1, CapEntry::free);
    }
    if let Some(dst) = procs[slot].caps.get_mut(cap) {
        *dst = entry;
    }
}

// -----------------------------------------------------------------------
// 768 — port_create
// -----------------------------------------------------------------------
pub(super) fn sys_port_create(rt_class: u32) -> i32 {
    let rtc = match rt_class {
        0 => ipc_port::RtClass::Control,
        1 => ipc_port::RtClass::Event,
        2 => ipc_port::RtClass::Audio,
        _ => return EINVAL,
    };
    let port_id = match ipc_port::port_create_with_class(rtc) {
        Some(id) => id,
        None => return -12,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_port::port_close_recv(port_id);
            ipc_port::port_close_send(port_id);
            return -12;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::PortRecv(port_id),
        rights: CAP_READ | CAP_WRITE | CAP_TRANSFER | CAP_DUP,
    });
    cap as i32
}

// -----------------------------------------------------------------------
// 769 — port_send
// -----------------------------------------------------------------------
/// wire 消息头盖发送者 pid：端口开了 `PORT_OPT_WIRE_SENDER` 才盖。
/// 载荷太短（够不到 sender 字段）一律不动——普通端口是任意字节流，
/// 只有显式 opt-in 的共享服务端口按 wire 头部布局解释。
fn stamp_wire_sender(port_id: u32, buf: &mut [u8]) {
    let off = abi::WIRE_HDR_SENDER_OFF as usize;
    if buf.len() < off + 4 {
        return;
    }
    if !ipc_port::port_wire_sender(port_id) {
        return;
    }
    let pid = crate::sched::current_pid();
    buf[off..off + 4].copy_from_slice(&pid.to_le_bytes());
}

pub(super) fn sys_port_send(
    cap_fd: u32,
    msg_ptr: u64,
    msg_len: u32,
    caps_ptr: u64,
    caps_len: u32,
) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortSend(id) | CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_WRITE == 0 {
        return EPERM;
    }
    let mut buf = [0u8; 4096];
    // 超长消息拒发(存量修复:此前静默截断到 4096 且报成功,接收方按短
    // 消息解析 → 协议层数据损坏;PORT_MSG_MAX 检查因截短永不触发)。
    if msg_len as usize > crate::ipc_port::PORT_MSG_MAX {
        return EMSGSIZE;
    }
    let n = msg_len as usize;
    if n > 0 && copy_from_user(msg_ptr, &mut buf[..n]).is_err() {
        return EFAULT;
    }
    // 内核盖章（客户端伪造不了）：端口 opt-in 后接收方直接读头里的 sender。
    stamp_wire_sender(port_id, &mut buf[..n]);
    const PORT_CAP_MAX: usize = 8;
    if caps_len as usize > PORT_CAP_MAX {
        return EINVAL;
    }
    let mut caps = alloc::vec::Vec::new();
    if caps_len != 0 {
        if check_user_ptr(caps_ptr, (caps_len as u64) * 4).is_err() {
            return EFAULT;
        }
        let mut raw = [0u8; PORT_CAP_MAX * 4];
        if copy_from_user(caps_ptr, &mut raw[..caps_len as usize * 4]).is_err() {
            return EFAULT;
        }
        if caps.try_reserve(caps_len as usize).is_err() { return ENOMEM; }
        for bytes in raw[..caps_len as usize * 4].chunks_exact(4) {
            let attached = cap_entry(slot, u32::from_le_bytes(bytes.try_into().unwrap()) as usize);
            if attached.is_free() { return EBADF; }
            if attached.rights & CAP_TRANSFER == 0 { return EPERM; }
            caps.push(attached);
        }
    }
    let msg = ipc_port::PortMessage {
        msg_type: ipc_port::msg_type::DATA,
        data: buf[..n].to_vec(),
        caps,
        band: 0,
        // 发送者由内核填（客户端伪造不了），接收方出队后经 SYS_PORT_PEER 读回。
        sender: crate::sched::current_pid(),
    };
    match ipc_port::port_enqueue(port_id, msg) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

// -----------------------------------------------------------------------
// 770 — port_recv (blocking)
// -----------------------------------------------------------------------
/// 双检命中后恢复当前线程的调度状态(此前标记为 Blocked 以等待 port 唤醒)。
fn unblock_port_recv_waiter(pid: u32) {
    let cur_tid = crate::sched::current_tid();
    let mut procs = process::table_locked();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
            // 自醒守卫（与 svc_wait 同）：本线程此刻仍在运行、尚未 yield，
            // 但双检窗口内 wake_port_waiters 可能已把 Blocked 的自己置
            // Runnable 并入队——直接继续跑会"线程在就绪队列里执行"，
            // 调度器切换到它 = 两核同跑一个内核栈（登录期 #PF 实证）。
            // 必须把可能挂上的队列项摘除并标 Running。
            crate::sched::rq_remove_all(pid, cur_tid);
            t.ipc_wait_kind = 0;
            t.ipc_wait_id = 0;
            // 自唤醒回到 Running：必须同时落本核属主（幽灵态根因）。
            crate::sched::resume_current(t, pid, 13);
        }
    }
}

pub(super) fn sys_port_recv(
    cap_fd: u32,
    msg_ptr: u64,
    msg_len: u32,
    caps_ptr: u64,
    caps_len: u32,
) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    // 存量修复(数据完整性):消息在出队前先校验用户缓冲——此前先 dequeue
    // 再拷贝且忽略 copy_to_user 失败,坏指针会让消息被静默吞掉(对端永远
    // 等不到回复,协议层死锁)。
    if msg_len != 0 && check_user_ptr(msg_ptr, msg_len as u64).is_err() {
        return EFAULT;
    }
    let carried = ipc_port::port_front_cap_count(port_id);
    if let Some(count) = carried {
        if (caps_len as usize) < count { return EINVAL; }
        if count > 0 && check_user_ptr(caps_ptr, (count as u64) * 4).is_err() { return EFAULT; }
        if msg_len != 0 && check_user_ptr(msg_ptr, msg_len as u64).is_err() { return EFAULT; }
        // Reserve descriptors before consuming the message. If this fails the
        // queued capabilities remain owned by the message and are not lost.
        let mut slots = alloc::vec::Vec::new();
        if slots.try_reserve(count).is_err() { return ENOMEM; }
        for _ in 0..count {
            let Some(new_cap) = alloc_cap(slot) else { return ENOMEM; };
            slots.push(new_cap);
        }
        match ipc_port::port_dequeue(port_id) {
            Some(mut msg) => {
                let n = msg.data.len().min(msg_len as usize);
                if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                    // 拷贝失败:消息(含随附 caps)放回队首,不丢消息。
                    ipc_port::port_requeue_front(port_id, msg);
                    return EFAULT;
                }
                let caps = core::mem::take(&mut msg.caps);
                let mut output = [0u8; 32];
                for ((new_cap, attached), bytes) in slots.into_iter().zip(caps).zip(output.chunks_exact_mut(4)) {
                    set_cap_entry(slot, new_cap, attached);
                    bytes.copy_from_slice(&(new_cap as u32).to_le_bytes());
                }
                if count > 0 { let _ = copy_to_user(caps_ptr, &output[..count * 4]); }
                return n as i32;
            }
            None => return EAGAIN,
        }
    }
    match ipc_port::port_dequeue(port_id) {
        Some(msg) => {
            let n = msg.data.len().min(msg_len as usize);
            if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                // 拷贝失败:消息放回队首(对端不被饿死),报 EFAULT。
                ipc_port::port_requeue_front(port_id, msg);
                return EFAULT;
            }
            n as i32
        }
        None => {
            let pid = sched::current_pid();
            let mut procs = process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                    t.ipc_wait_kind = 2;
                    t.ipc_wait_id = port_id;
                    t.ipc_block_tick = crate::time::ticks();
                    t.state = process::ThreadState::Blocked;
                }
            }
            drop(procs);
            if let Some(mut msg) = ipc_port::port_dequeue(port_id) {
                // 双检：消除「dequeue(None) 之后、设 Blocked 之前」消息已入队、
                // wake_port_waiters 已跑过的竞态——此时直接消费消息并恢复线程状态。
                // 存量修复:此前的双检分支只拷 data,随附 caps 被 PortMessage
                // Drop 释放 addref,接收方永远拿不到能力。现按 carried 路径
                // 同样语义交付;容量/资源不足时原样放回队首。
                let count = msg.caps.len();
                if count > caps_len as usize {
                    ipc_port::port_requeue_front(port_id, msg);
                    unblock_port_recv_waiter(pid);
                    return EINVAL;
                }
                let mut slots = alloc::vec::Vec::new();
                if slots.try_reserve(count).is_err() {
                    ipc_port::port_requeue_front(port_id, msg);
                    unblock_port_recv_waiter(pid);
                    return ENOMEM;
                }
                for _ in 0..count {
                    let Some(new_cap) = alloc_cap(slot) else {
                        ipc_port::port_requeue_front(port_id, msg);
                        unblock_port_recv_waiter(pid);
                        return ENOMEM;
                    };
                    slots.push(new_cap);
                }
                let n = msg.data.len().min(msg_len as usize);
                if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                    // 拷贝失败:消息放回队首(不丢),线程恢复运行态。
                    ipc_port::port_requeue_front(port_id, msg);
                    unblock_port_recv_waiter(pid);
                    return EFAULT;
                }
                let caps = core::mem::take(&mut msg.caps);
                let mut output = [0u8; 32];
                for ((new_cap, attached), bytes) in slots.into_iter().zip(caps).zip(output.chunks_exact_mut(4)) {
                    set_cap_entry(slot, new_cap, attached);
                    bytes.copy_from_slice(&(new_cap as u32).to_le_bytes());
                }
                if count > 0 { let _ = copy_to_user(caps_ptr, &output[..count * 4]); }
                unblock_port_recv_waiter(pid);
                return n as i32;
            }
            block_and_restart_syscall()
        }
    }
}

// -----------------------------------------------------------------------
// 772 — port_tryrecv (non-blocking)
// -----------------------------------------------------------------------
pub(super) fn sys_port_tryrecv(cap_fd: u32, msg_ptr: u64, msg_len: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    // 出队前先校验用户缓冲(否则坏指针会让消息被静默吞掉)。
    if msg_len != 0 && check_user_ptr(msg_ptr, msg_len as u64).is_err() {
        return EFAULT;
    }
    match ipc_port::port_dequeue(port_id) {
        Some(msg) => {
            let n = msg.data.len().min(msg_len as usize);
            if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                // 拷贝失败:消息放回队首(不丢)。
                ipc_port::port_requeue_front(port_id, msg);
                return EFAULT;
            }
            n as i32
        }
        None => EAGAIN,
    }
}

// -----------------------------------------------------------------------
// 775 — port_recv_timeout(cap_fd, msg_ptr, msg_len, caps_ptr, caps_len, timeout_ms)
//   带超时接收：消息 + caps 交付语义与 port_recv 相同；超时返 EAGAIN。
//   timeout_ms = 0 等价 tryrecv。同步 RPC 等回复的基础原语。
// -----------------------------------------------------------------------
pub(super) fn sys_port_recv_timeout(
    cap_fd: u32,
    msg_ptr: u64,
    msg_len: u32,
    caps_ptr: u64,
    caps_len: u32,
    timeout_ms: u32,
) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let port_id = match cap_entry(slot, cap_fd as usize).object {
        CapObject::PortRecv(id) => {
            if cap_entry(slot, cap_fd as usize).rights & CAP_READ == 0 { return EPERM; }
            id
        }
        _ => return EBADF,
    };
    // 截止点必须**跨 syscall 重放**保持。旧实现每次重放都按 `now` 重算，
    // 于是任何"在 timeout 内到达的唤醒"（端口消息、设备 IRQ 唤醒的驱动
    // 等待）都会把截止点往后推，限时等待永不超时（V18 遗留的端口活锁）。
    // 起点记在 `ipc_block_tick`：首次阻塞时写，唤醒方只清 wait_kind/id；
    // 本函数返回（成功/超时/错误）时清零。
    let pid0 = sched::current_pid();
    let tid0 = crate::sched::current_tid();
    // 截止点沿用历史语义：`deadline_ns_from_ticks()` 是"剩余 tick→剩余 ns"
    // 的相对换算，频繁唤醒下每次重放都会把它刷新成 now+timeout（限时等待
    // 不真正到期）。honor 绝对 deadline 需要先修消费方对 EAGAIN 的处理：
    // 实测会让 `volumes` 的 USB 卷写入失败（见 MODULE-TREE V18 遗留）。
    // 端口事件模式不依赖超时（有事件就返回），所以仍可用。
    let start_tick = process::with_thread(pid0, tid0, |t| t.ipc_block_tick).unwrap_or(0);
    if timeout_ms == 0 {
        process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
    }
    let deadline = if timeout_ms > 0 {
        let dl = if start_tick != 0 {
            crate::time::deadline_ns_from_ticks(start_tick)
                .saturating_add(timeout_ms as u64 * 1_000_000)
        } else {
            crate::time::now_ns().saturating_add(timeout_ms as u64 * 1_000_000)
        };
        Some(dl)
    } else {
        None
    };
    // 出队前先校验用户缓冲(否则坏指针会让消息被静默吞掉,对端永远等不到)。
    if msg_len != 0 && check_user_ptr(msg_ptr, msg_len as u64).is_err() {
        process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
        return EFAULT;
    }
    loop {
        let carried = ipc_port::port_front_cap_count(port_id);
        if let Some(count) = carried {
            if (caps_len as usize) < count { return EINVAL; }
            if count > 0 && check_user_ptr(caps_ptr, (count as u64) * 4).is_err() { return EFAULT; }
            if msg_len != 0 && check_user_ptr(msg_ptr, msg_len as u64).is_err() { return EFAULT; }
            let mut slots = alloc::vec::Vec::new();
            if slots.try_reserve(count).is_err() { return ENOMEM; }
            for _ in 0..count {
                let Some(new_cap) = alloc_cap(slot) else { return ENOMEM; };
                slots.push(new_cap);
            }
            if let Some(mut msg) = ipc_port::port_dequeue(port_id) {
                let n = msg.data.len().min(msg_len as usize);
                if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                    // 拷贝失败:消息放回队首(不丢)。
                    ipc_port::port_requeue_front(port_id, msg);
                    return EFAULT;
                }
                let caps = core::mem::take(&mut msg.caps);
                let mut output = [0u8; 32];
                for ((new_cap, attached), bytes) in slots.into_iter().zip(caps).zip(output.chunks_exact_mut(4)) {
                    set_cap_entry(slot, new_cap, attached);
                    bytes.copy_from_slice(&(new_cap as u32).to_le_bytes());
                }
                if count > 0 { let _ = copy_to_user(caps_ptr, &output[..count * 4]); }
                process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
                crate::driver::user_irq_clear_waiter();
                return n as i32;
            }
            // front_cap_count 曾报有 caps 但已被别的线程取走：回落空路径。
        } else if let Some(msg) = ipc_port::port_dequeue(port_id) {
            let n = msg.data.len().min(msg_len as usize);
            if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                // 拷贝失败:消息放回队首(不丢)。
                ipc_port::port_requeue_front(port_id, msg);
                process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
                return EFAULT;
            }
            process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
            crate::driver::user_irq_clear_waiter();
            return n as i32;
        }
        // 端口事件模式：设备 IRQ 以 1 字节消息投递（值 = 合并计数）。
        let ev = crate::driver::user_irq_port_take(port_id);
        if ev != 0 {
            if msg_len < 1 {
                return EINVAL;
            }
            let b = [ev.min(255) as u8];
            if copy_to_user(msg_ptr, &b).is_err() {
                process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
                return EFAULT;
            }
            process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
            crate::driver::user_irq_clear_waiter();
            return 1;
        }
        // 队列空：超时判定 → 阻塞等消息或到期。
        if let Some(dl) = deadline {
            if crate::time::now_ns() >= dl {
                process::with_thread(pid0, tid0, |t| t.ipc_block_tick = 0);
                crate::driver::user_irq_clear_waiter();
                return EAGAIN;
            }
        } else if timeout_ms == 0 {
            return EAGAIN;
        }
        // 标记 Blocked（kind=2）后睡到 deadline；消息到达由
        // wake_port_waiters 提前唤醒，循环复查。
        let pid = sched::current_pid();
        let cur_tid = crate::sched::current_tid();
        {
            let mut procs = process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                    t.ipc_wait_kind = 2;
                    t.ipc_wait_id = port_id;
                    // 首次阻塞才写起点：重放不能刷新它（否则截止点永远推后）。
                    if t.ipc_block_tick == 0 {
                        t.ipc_block_tick = crate::time::ticks();
                    }
                    t.state = process::ThreadState::Blocked;
                }
            }
        }
        if crate::driver::user_irq_waits_on(port_id, pid) {
            crate::driver::user_irq_set_waiter(pid, cur_tid);
        }
        // 双检：Blocked 设置与消息入队竞态——有消息立即复查。
        // 自醒守卫：摘除双检窗口内 wake 可能挂上的队列项（见
        // unblock_port_recv_waiter 同类修复）。
        if ipc_port::port_has_message(port_id) {
            crate::sched::rq_remove_all(pid, cur_tid);
            let mut procs = process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                    t.ipc_wait_kind = 0;
                    t.ipc_wait_id = 0;
                    crate::sched::resume_current(t, pid, 14);
                }
            }
            continue;
        }
        match deadline {
            Some(dl) => {
                // 限时等待走**完成槽**（与 poll 同一套 V8 机制）：定时器到期
                // 由调度出口把 EAGAIN 直接写回帧（不重放），消息到达则退回
                // RIP 重放一次去取消息。旧实现"睡到 deadline 再重放整条
                // syscall"在频繁唤醒下永远拿不到超时（每次重放刷新截止点），
                // 并且每到点重放一次，和 USB 卷 I/O 互相干扰。
                let Some(token) =
                    crate::completion::alloc(crate::completion::KIND_PORT_WAIT, pid, cur_tid)
                else {
                    return ENOMEM;
                };
                {
                    let mut procs = process::table_locked();
                    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                            t.ipc_wait_kind = 2;
                            t.ipc_wait_id = port_id;
                            if t.ipc_block_tick == 0 {
                                t.ipc_block_tick = crate::time::ticks();
                            }
                            t.state = crate::process::ThreadState::Blocked;
                            t.sleep_until = dl;
                            t.pending_completion = token;
                            crate::timer::cancel_for(pid, cur_tid);
                            crate::timer::add(dl, pid, cur_tid);
                        } else {
                            drop(procs);
                            crate::completion::free(token);
                            return ESRCH;
                        }
                    } else {
                        drop(procs);
                        crate::completion::free(token);
                        return ESRCH;
                    }
                }
                crate::sched::arm_timer_deadline_ns(dl);
                // 双检：置 Blocked 与消息入队竞态。有消息就撤销等待、回外层
                // 重新出队（否则会睡到超时，白丢一条消息）。
                if ipc_port::port_has_message(port_id) {
                    crate::sched::rq_remove_all(pid, cur_tid);
                    let _ = process::with_thread(pid, cur_tid, |t| {
                        if t.pending_completion == token {
                            t.pending_completion = 0;
                        }
                        t.ipc_wait_kind = 0;
                        t.ipc_wait_id = 0;
                        t.sleep_until = 0;
                        t.state = crate::process::ThreadState::Running;
                    });
                    crate::completion::free(token);
                    continue;
                }
                loop {
                    crate::sched::yield_current();
                    if let Some(r) = crate::completion::try_take(token) {
                        crate::sched::rq_remove_all(pid, cur_tid);
                        let _ = process::with_thread(pid, cur_tid, |t| {
                            if t.pending_completion == token {
                                t.pending_completion = 0;
                            }
                            t.ipc_wait_kind = 0;
                            t.ipc_wait_id = 0;
                            t.sleep_until = 0;
                            // 起点必须清：否则下一次带超时调用会用上一轮
                            // 的起点算出已经过去的截止点，立刻 EAGAIN。
                            t.ipc_block_tick = 0;
                            t.state = crate::process::ThreadState::Running;
                        });
                        crate::completion::free(token);
                        let v = if r == 0 { EAGAIN as i64 } else { r };
                        return v as i32;
                    }
                    // 完成槽依赖定时器 complete；唤醒偶发丢失时这个内层循环
                    // 没有出口（poll 的同类注释），到点自己超时返回。
                    if crate::time::now_ns() >= dl {
                        crate::sched::rq_remove_all(pid, cur_tid);
                        let _ = process::with_thread(pid, cur_tid, |t| {
                            if t.pending_completion == token {
                                t.pending_completion = 0;
                            }
                            t.ipc_wait_kind = 0;
                            t.ipc_wait_id = 0;
                            t.sleep_until = 0;
                            t.state = crate::process::ThreadState::Running;
                        });
                        crate::completion::free(token);
                        return EAGAIN;
                    }
                }
            }
            None => {
                // timeout_ms 无穷大情形不在本调用语义内（0=tryrecv，>0=限时）。
                return EAGAIN;
            }
        }
    }
}
// -----------------------------------------------------------------------
// 791 — ns_watch(watch_port_cap, ns_filter)：注册 watch 端口。
// -----------------------------------------------------------------------
pub(super) fn sys_ns_watch(watch_cap_fd: u32, ns_filter: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let port_id = match cap_entry(slot, watch_cap_fd as usize).object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if ipc_namespace::ns_watch(port_id, ns_filter) { 0 } else { ENOMEM }
}

// -----------------------------------------------------------------------
// 792 — ns_set_info(ns_cap, name_ptr, kind, meta_ptr, meta_len)
// -----------------------------------------------------------------------
pub(super) fn sys_ns_set_info(ns_cap: u32, name_ptr: u64, kind: u32, meta_ptr: u64, meta_len: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let ns_id = match cap_entry(slot, ns_cap as usize).object { CapObject::Namespace(id) => id, _ => return EBADF };
    let mut name = [0u8; ipc_namespace::NS_NAME_LEN];
    let n = match copy_user_str(name_ptr, &mut name) { Ok(n) => n, Err(e) => return e };
    if meta_len as usize > ipc_namespace::NS_META_LEN { return EINVAL; }
    let mut meta = [0u8; ipc_namespace::NS_META_LEN];
    if meta_len > 0 {
        if check_user_ptr(meta_ptr, meta_len as u64).is_err() { return EFAULT; }
        if copy_from_user(meta_ptr, &mut meta[..meta_len as usize]).is_err() { return EFAULT; }
    }
    if ipc_namespace::ns_set_info(ns_id, &name[..n], kind, &meta[..meta_len as usize]) { 0 } else { EINVAL }
}

// -----------------------------------------------------------------------
// 771 — port_poll (blocking until message available)
// -----------------------------------------------------------------------
pub(super) fn sys_port_poll(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if ipc_port::port_has_message(port_id) {
        return 1;
    }
    let pid = sched::current_pid();
    let mut procs = process::table_locked();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
            t.ipc_wait_kind = 3;
            t.ipc_wait_id = port_id;
            t.ipc_block_tick = crate::time::ticks();
            t.state = process::ThreadState::Blocked;
        }
    }
    drop(procs);
    block_and_restart_syscall()
}

// -----------------------------------------------------------------------
// 688 — signal_create
// -----------------------------------------------------------------------
pub(super) fn sys_sig_create(init_count: u32) -> i32 {
    let sig_id = match ipc_signal::signal_create_with_count(init_count) {
        Some(id) => id,
        None => return -12,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_signal::signal_close(sig_id);
            return -12;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::Signal(sig_id),
        rights: CAP_READ | CAP_WRITE | CAP_TRANSFER | CAP_DUP,
    });
    cap as i32
}

// -----------------------------------------------------------------------
// 689 — signal_post
// -----------------------------------------------------------------------
pub(super) fn sys_sig_post(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_WRITE == 0 {
        return EPERM;
    }
    if ipc_signal::signal_post(sig_id) { 0 } else { EBADF }
}

// -----------------------------------------------------------------------
// 690 — signal_wait (blocking)
// -----------------------------------------------------------------------
pub(super) fn sys_sig_wait(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    if ipc_signal::signal_trywait(sig_id).is_ok() {
        return 0;
    }
    let pid = sched::current_pid();
    let mut procs = process::table_locked();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
            t.ipc_wait_kind = 1;
            t.ipc_wait_id = sig_id;
            t.ipc_block_tick = crate::time::ticks();
            t.state = process::ThreadState::Blocked;
        }
    }
    drop(procs);
    if ipc_signal::signal_trywait(sig_id).is_ok() {
    // 双检：消除 ??wake_signal_waiters 的竞态（??port_recv） ??
    // 自醒守卫：同 unblock_port_recv_waiter（rq_remove_all + Running）。
        crate::sched::rq_remove_all(pid, crate::sched::current_tid());
        let mut procs = process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                crate::sched::resume_current(t, pid, 15);
            }
        }
        drop(procs);
        return 0;
    }
    block_and_restart_syscall()
}

// -----------------------------------------------------------------------
// 691 — signal_trywait (non-blocking)
// -----------------------------------------------------------------------
pub(super) fn sys_sig_trywait(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    match ipc_signal::signal_trywait(sig_id) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

// -----------------------------------------------------------------------
// 641 — shm_create
// -----------------------------------------------------------------------
pub(super) fn sys_shm_create(size: u64) -> i32 {
    sys_shm_create_with_attrs(size, ipc_shm::ShmAttrs::default_for(size))
}

pub(super) fn sys_shm_create_with_attrs(size: u64, attrs: ipc_shm::ShmAttrs) -> i32 {
    if size == 0 || size > 64 * 1024 * 1024 {
        return EINVAL;
    }
    let shm_id = match ipc_shm::shm_create_with_attrs(size, attrs) {
        Some(id) => id,
        None => return -12,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_shm::shm_close(shm_id);
            return -12;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::ShmRegion(shm_id),
        rights: CAP_READ | CAP_WRITE | CAP_MAP | CAP_TRANSFER | CAP_DUP,
    });
    cap as i32
}

/// Extended, ABI-additive shared-memory create: attr_bits uses bit 0 for
/// unswappable, bit 1 for huge-page preference and bits 8..15 for NUMA node.
pub(super) fn sys_shm_create_ex(size: u64, attr_bits: u32) -> i32 {
    sys_shm_create_with_attrs(size, ipc_shm::ShmAttrs::from_bits(attr_bits, size))
}

// -----------------------------------------------------------------------
// 645 — shm_map (returns u64 virtual address)
// -----------------------------------------------------------------------
pub(super) fn sys_shm_map(cap_fd: u32) -> u64 {
    let Some(slot) = current_proc_slot() else { return ESRCH as u64; };
    let entry = cap_entry(slot, cap_fd as usize);
    let shm_id = match entry.object {
        CapObject::ShmRegion(id) => id,
        _ => return EBADF as u64,
    };
    if entry.rights & CAP_MAP == 0 {
        return EPERM as u64;
    }
    ipc_shm::shm_map_current(shm_id, 0)
}

// -----------------------------------------------------------------------
// 647 — shm_unmap
// -----------------------------------------------------------------------
pub(super) fn sys_shm_unmap(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let shm_id = match entry.object {
        CapObject::ShmRegion(id) => id,
        _ => return EBADF,
    };
    if ipc_shm::shm_unmap_current(shm_id) { 0 } else { EBADF }
}

// -----------------------------------------------------------------------
// 643 — shm_get_attrs: out_ptr receives [phys: u64, size: u64]
// -----------------------------------------------------------------------
pub(super) fn sys_shm_get_attrs(cap_fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let shm_id = match entry.object {
        CapObject::ShmRegion(id) => id,
        _ => return EBADF,
    };
    let (phys, size) = match ipc_shm::shm_attrs(shm_id) {
        Some(v) => v,
        None => return EBADF,
    };
    let mut buf = [0u8; 16];
    buf[0..8].copy_from_slice(&phys.to_le_bytes());
    buf[8..16].copy_from_slice(&size.to_le_bytes());
    if copy_to_user(out_ptr, &buf).is_err() {
        return EFAULT;
    }
    0
}

/// Extended attributes: `[phys:u64, size:u64, attr_bits:u32, reserved:u32]`.
pub(super) fn sys_shm_get_attrs_ex(cap_fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let CapObject::ShmRegion(shm_id) = entry.object else { return EBADF; };
    let Some((phys, size, attrs)) = ipc_shm::shm_attrs_extended(shm_id) else { return EBADF; };
    let mut buf = [0u8; 24];
    buf[..8].copy_from_slice(&phys.to_le_bytes());
    buf[8..16].copy_from_slice(&size.to_le_bytes());
    buf[16..20].copy_from_slice(&attrs.bits().to_le_bytes());
    if copy_to_user(out_ptr, &buf).is_err() { EFAULT } else { 0 }
}

// -----------------------------------------------------------------------
// 646 — shm_resize(new_size)：增长=新连续块+拷贝+释放旧块；缩短=释放尾部帧。
// 仅当无活跃映射（maps==0）时允许；已有映射进程需重新 shm_map 才见新尺寸。
// -----------------------------------------------------------------------
pub(super) fn sys_shm_resize(cap_fd: u32, new_size: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let shm_id = match cap_entry(slot, cap_fd as usize).object {
        CapObject::ShmRegion(id) => id,
        _ => return EBADF,
    };
    match ipc_shm::shm_resize(shm_id, new_size) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

// -----------------------------------------------------------------------
// 648 — shm_open(name, flags, mode) → cap fd（POSIX 命名内存对象）
// -----------------------------------------------------------------------
pub(super) fn sys_shm_open(name_ptr: u64, flags: u32, mode: u32) -> i32 {
    let mut name = [0u8; ipc_shm::SHM_NAME_MAX];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cred = crate::security::current();
    let shm_id = match ipc_shm::shm_open_named(
        &name[..n],
        flags,
        mode as u16,
        cred.euid,
        cred.egid as u32,
    ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(slot) = current_proc_slot() else {
        ipc_shm::shm_close(shm_id);
        return ESRCH;
    };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_shm::shm_close(shm_id);
            return ENOMEM;
        }
    };
    // shm_open 只接受读写打开（POSIX 内存对象无只读语义）。
    if flags & 3 == 0 {
        ipc_shm::shm_close(shm_id);
        return EINVAL;
    }
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::ShmRegion(shm_id),
        rights: CAP_READ | CAP_WRITE | CAP_MAP | CAP_TRANSFER | CAP_DUP,
    });
    cap as i32
}

// -----------------------------------------------------------------------
// 649 — shm_unlink(name)：只删名字，fd/映射继续有效
// -----------------------------------------------------------------------
pub(super) fn sys_shm_unlink(name_ptr: u64) -> i32 {
    let mut name = [0u8; ipc_shm::SHM_NAME_MAX];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cred = crate::security::current();
    ipc_shm::shm_unlink_named(&name[..n], cred.euid, cred.egid as u32)
}

// -----------------------------------------------------------------------
// 679-684 — POSIX 消息队列
// -----------------------------------------------------------------------
fn mq_of(slot: usize, fd: u32, want: u32) -> Result<u32, i32> {
    let entry = cap_entry(slot, fd as usize);
    let id = match entry.object {
        CapObject::Mq(id) => id,
        _ => return Err(EBADF),
    };
    if entry.rights & want == 0 {
        return Err(EPERM);
    }
    Ok(id)
}

/// 679 — mq_open(name, flags, mode, maxmsg, msgsize) → cap fd
pub(super) fn sys_mq_open(
    name_ptr: u64,
    flags: u32,
    mode: u32,
    maxmsg: u32,
    msgsize: u32,
) -> i32 {
    let mut name = [0u8; crate::ipc_mq::MQ_NAME_MAX];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cred = crate::security::current();
    let mq_id = match crate::ipc_mq::mq_open_named(
        &name[..n],
        flags,
        mode as u16,
        cred.euid,
        cred.egid as u32,
        maxmsg,
        msgsize,
    ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(slot) = current_proc_slot() else {
        crate::ipc_mq::mq_close(mq_id);
        return ESRCH;
    };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            crate::ipc_mq::mq_close(mq_id);
            return ENOMEM;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::Mq(mq_id),
        rights: CAP_READ | CAP_WRITE | CAP_DUP | CAP_TRANSFER,
    });
    cap as i32
}

/// 680 — mq_send(fd, buf, len, prio)
pub(super) fn sys_mq_send(fd: u32, buf_ptr: u64, len: u32, prio: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mq_id = match mq_of(slot, fd, CAP_WRITE) {
        Ok(id) => id,
        Err(e) => return e,
    };
    if len == 0 || len > crate::ipc_mq::MQ_MSGSIZE_LIMIT || check_user_ptr(buf_ptr, len as u64).is_err() {
        return EINVAL;
    }
    let mut buf = alloc::vec![0u8; len as usize];
    if copy_from_user(buf_ptr, &mut buf).is_err() {
        return EFAULT;
    }
    let queued = match crate::ipc_mq::mq_send(mq_id, prio, &buf) {
        Ok(()) => true,
        Err(e) => return e,
    };
    if queued {
        // 通知 + 唤醒阻塞的接收者。
        if let Some(n) = crate::ipc_mq::mq_take_notify(mq_id) {
            crate::syscall::sys_signal::post_event(n.pid, n.signo, n.value, process::SI_MESGQ);
        }
        wake_mq_waiters(mq_id, 5);
    }
    0
}

/// 681 — mq_recv(fd, buf, buflen, prio_out, deadline_ns)
pub(super) fn sys_mq_recv(
    fd: u32,
    buf_ptr: u64,
    buflen: u32,
    prio_ptr: u64,
    deadline_ns: u64,
) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mq_id = match mq_of(slot, fd, CAP_READ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    if buflen == 0 || buflen > crate::ipc_mq::MQ_MSGSIZE_LIMIT {
        return EINVAL;
    }
    if check_user_ptr(buf_ptr, buflen as u64).is_err() {
        return EFAULT;
    }
    if prio_ptr != 0 && check_user_ptr(prio_ptr, 4).is_err() {
        return EFAULT;
    }
    let pid = sched::current_pid();
    let tid = sched::current_tid();
    let (stored, armed_sleep) = thread_wait_state(pid, tid);
    let deadline = if stored != 0 { stored } else { deadline_ns };
    if deadline != 0 && crate::time::now_ns() >= deadline {
        ipc_wait_clear(pid, tid);
        return super::ETIMEDOUT;
    }
    let mut buf = alloc::vec![0u8; buflen as usize];
    match crate::ipc_mq::mq_recv(mq_id, &mut buf) {
        Ok((n, prio)) => {
            ipc_wait_clear(pid, tid);
            if copy_to_user(buf_ptr, &buf[..n]).is_err() {
                return EFAULT;
            }
            if prio_ptr != 0 && copy_to_user(prio_ptr, &prio.to_le_bytes()).is_err() {
                return EFAULT;
            }
            // 腾出空位：唤醒阻塞中的发送者。
            wake_mq_waiters(mq_id, 6);
            return n as i32;
        }
        Err(e) if e != EAGAIN => return e,
        Err(_) => {}
    }
    let arm = deadline != 0 && !(stored != 0 && armed_sleep == deadline);
    {
        let mut procs = process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.ipc_wait_kind = 5;
                t.ipc_wait_id = mq_id;
                t.ipc_block_tick = crate::time::ticks();
                t.ipc_wait_deadline_ns = deadline;
                t.state = process::ThreadState::Blocked;
                if arm {
                    t.sleep_until = deadline;
                    crate::timer::cancel_for(pid, tid);
                    crate::timer::add(deadline, pid, tid);
                }
            }
        }
    }
    if arm {
        crate::sched::arm_timer_deadline_ns(deadline);
    }
    block_and_restart_syscall()
}

/// 682 — mq_notify(fd, signo, value, enable)
pub(super) fn sys_mq_notify(fd: u32, signo: u32, value: u64, enable: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mq_id = match mq_of(slot, fd, CAP_READ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let notify = if enable != 0 {
        if signo == 0 || signo >= process::NSIG as u32 {
            return EINVAL;
        }
        Some(crate::ipc_mq::MqNotify {
            pid: crate::sched::current_pid(),
            signo,
            value,
        })
    } else {
        None
    };
    match crate::ipc_mq::mq_set_notify(mq_id, notify) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// 683 — mq_unlink(name)
pub(super) fn sys_mq_unlink(name_ptr: u64) -> i32 {
    let mut name = [0u8; crate::ipc_mq::MQ_NAME_MAX];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cred = crate::security::current();
    crate::ipc_mq::mq_unlink_named(&name[..n], cred.euid, cred.egid as u32)
}

/// 684 — mq_getattr(fd, out) → [maxmsg, msgsize, curmsgs, 0]
pub(super) fn sys_mq_getattr(fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mq_id = match mq_of(slot, fd, CAP_READ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    if check_user_ptr(out_ptr, 16).is_err() {
        return EFAULT;
    }
    let (maxmsg, msgsize, cur) = match crate::ipc_mq::mq_getattr(mq_id) {
        Some(v) => v,
        None => return EBADF,
    };
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&maxmsg.to_le_bytes());
    out[4..8].copy_from_slice(&msgsize.to_le_bytes());
    out[8..12].copy_from_slice(&cur.to_le_bytes());
    if copy_to_user(out_ptr, &out).is_err() {
        return EFAULT;
    }
    0
}

/// 687 — mq_timedsend(fd, buf, len, prio, deadline_ns)
pub(super) fn sys_mq_timedsend(
    fd: u32,
    buf_ptr: u64,
    len: u32,
    prio: u32,
    deadline_ns: u64,
) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mq_id = match mq_of(slot, fd, CAP_WRITE) {
        Ok(id) => id,
        Err(e) => return e,
    };
    if len == 0 || len > crate::ipc_mq::MQ_MSGSIZE_LIMIT || check_user_ptr(buf_ptr, len as u64).is_err()
    {
        return EINVAL;
    }
    let mut buf = alloc::vec![0u8; len as usize];
    if copy_from_user(buf_ptr, &mut buf).is_err() {
        return EFAULT;
    }
    let pid = sched::current_pid();
    let tid = sched::current_tid();
    let (stored, armed_sleep) = thread_wait_state(pid, tid);
    let deadline = if stored != 0 { stored } else { deadline_ns };
    if deadline != 0 && crate::time::now_ns() >= deadline {
        ipc_wait_clear(pid, tid);
        return super::ETIMEDOUT;
    }
    match crate::ipc_mq::mq_send(mq_id, prio, &buf) {
        Ok(()) => {
            ipc_wait_clear(pid, tid);
            if let Some(n) = crate::ipc_mq::mq_take_notify(mq_id) {
                crate::syscall::sys_signal::post_event(n.pid, n.signo, n.value, process::SI_MESGQ);
            }
            wake_mq_waiters(mq_id, 5);
            return 0;
        }
        Err(e) if e != EAGAIN => return e,
        Err(_) => {}
    }
    let arm = deadline != 0 && !(stored != 0 && armed_sleep == deadline);
    {
        let mut procs = process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.ipc_wait_kind = 6;
                t.ipc_wait_id = mq_id;
                t.ipc_block_tick = crate::time::ticks();
                t.ipc_wait_deadline_ns = deadline;
                t.state = process::ThreadState::Blocked;
                if arm {
                    t.sleep_until = deadline;
                    crate::timer::cancel_for(pid, tid);
                    crate::timer::add(deadline, pid, tid);
                }
            }
        }
    }
    if arm {
        crate::sched::arm_timer_deadline_ns(deadline);
    }
    block_and_restart_syscall()
}

fn thread_wait_state(pid: u32, tid: u32) -> (u64, u64) {
    let procs = process::table_locked();
    procs
        .iter()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
        .map(|t| (t.ipc_wait_deadline_ns, t.sleep_until))
        .unwrap_or((0, 0))
}

fn wake_mq_waiters(mq_id: u32, kind: u8) {
    let me = crate::percpu::cpu_id();
    let mut wake: alloc::vec::Vec<(u32, u32)> = alloc::vec::Vec::new();
    {
        let mut procs = process::table_locked();
        for p in procs.iter_mut() {
            for t in p.threads.iter_mut() {
                if t.state == process::ThreadState::Blocked
                    && t.ipc_wait_kind == kind
                    && t.ipc_wait_id == mq_id
                {
                    t.ipc_wait_kind = 0;
                    t.ipc_wait_id = 0;
                    t.state = process::ThreadState::Runnable;
                    let prio = t.priority.saturating_add(t.prio_boost);
                    let target_cpu = t.last_cpu as u32;
                    crate::sched::rq_enqueue_on(target_cpu, p.pid, t.tid, prio, t.vruntime);
                    // 跨核必须发 IPI：目标核可能正 hlt，不能只等它的定时器。
                    if target_cpu != me {
                        crate::apic::send_ipi(target_cpu as u8);
                    }
                    wake.push((p.pid, t.tid));
                }
            }
        }
    }
    let _ = (me, wake);
}

// -----------------------------------------------------------------------
// 654 — signal_wait_to(cap_fd, deadline_ns)：带截止的等待
// -----------------------------------------------------------------------
/// `sem_timedwait` 的内核侧：一次阻塞到绝对截止（单调纳秒），到点返回
/// `ETIMEDOUT`。与 `FUTEX_WAIT` 用同一套「截止点跨重放保持」模型。
pub(super) fn sys_sig_wait_to(cap_fd: u32, deadline_ns: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    let pid = sched::current_pid();
    let tid = sched::current_tid();
    // 重放沿用首个截止点（相对超时重新计时 = 永不超时）。
    let (stored, armed_sleep) = {
        let mut procs = process::table_locked();
        procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
            .map(|t| (t.ipc_wait_deadline_ns, t.sleep_until))
            .unwrap_or((0, 0))
    };
    let deadline = if stored != 0 { stored } else { deadline_ns };
    if deadline != 0 && crate::time::now_ns() >= deadline {
        ipc_wait_clear(pid, tid);
        return super::ETIMEDOUT;
    }
    if ipc_signal::signal_trywait(sig_id).is_ok() {
        ipc_wait_clear(pid, tid);
        return 0;
    }
    // 只在没有在途定时器时装（早醒后重放必须重新装，否则永久睡死）。
    let arm = deadline != 0 && !(stored != 0 && armed_sleep == deadline);
    {
        let mut procs = process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.ipc_wait_kind = 1;
                t.ipc_wait_id = sig_id;
                t.ipc_block_tick = crate::time::ticks();
                t.ipc_wait_deadline_ns = deadline;
                t.state = process::ThreadState::Blocked;
                if arm {
                    t.sleep_until = deadline;
                    crate::timer::cancel_for(pid, tid);
                    crate::timer::add(deadline, pid, tid);
                }
                {
                    static NA: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    if NA.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
                        crate::diag::emit(
                            crate::diag::Domain::Ipc,
                            3,
                            sig_id as u64,
                            ((pid as u64) << 32) | tid as u64,
                            deadline,
                        );
                    }
                }
            }
        }
    }
    if arm {
        crate::sched::arm_timer_deadline_ns(deadline);
    }
    block_and_restart_syscall()
}

fn ipc_wait_clear(pid: u32, tid: u32) {
    let mut procs = process::table_locked();
    if let Some(t) = procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
    {
        t.ipc_wait_kind = 0;
        t.ipc_wait_id = 0;
        t.ipc_wait_deadline_ns = 0;
    }
}

// -----------------------------------------------------------------------
// 655 — signal_value(cap_fd)：当前计数（非阻塞）
// -----------------------------------------------------------------------
pub(super) fn sys_sig_value(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    ipc_signal::signal_count(sig_id) as i32
}

// -----------------------------------------------------------------------
// 656 — sem_open(name, flags, mode, value)：POSIX 命名信号量
// -----------------------------------------------------------------------
pub(super) fn sys_sem_open(name_ptr: u64, flags: u32, mode: u32, init: u32) -> i32 {
    let mut name = [0u8; 64];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cred = crate::security::current();
    let sig_id = match ipc_signal::signal_open_named(
        &name[..n], flags, mode as u16, cred.euid, cred.egid as u32, init,
    ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(slot) = current_proc_slot() else {
        ipc_signal::signal_close(sig_id);
        return ESRCH;
    };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_signal::signal_close(sig_id);
            return ENOMEM;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::Signal(sig_id),
        rights: CAP_READ | CAP_WRITE | CAP_DUP | CAP_TRANSFER,
    });
    cap as i32
}

// -----------------------------------------------------------------------
// 657 — sem_unlink(name)
// -----------------------------------------------------------------------
pub(super) fn sys_sem_unlink(name_ptr: u64) -> i32 {
    let mut name = [0u8; 64];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cred = crate::security::current();
    ipc_signal::signal_unlink_named(&name[..n], cred.euid, cred.egid as u32)
}

// -----------------------------------------------------------------------
// 784 — ns_create(name_ptr)
// -----------------------------------------------------------------------
pub(super) fn sys_ns_create(name_ptr: u64) -> i32 {
    let mut name_buf = [0u8; 64];
    let n = match copy_user_str(name_ptr, &mut name_buf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let ns_id = match ipc_namespace::ns_create(&name_buf[..n]) {
        Some(id) => id,
        None => return -12,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_namespace::ns_close(ns_id);
            return -12;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::Namespace(ns_id),
        rights: CAP_READ | CAP_WRITE | CAP_TRANSFER | CAP_DUP,
    });
    cap as i32
}

// -----------------------------------------------------------------------
// 785 — ns_register(ns_cap, port_cap_fd) -> i32
// -----------------------------------------------------------------------
pub(super) fn sys_ns_register(ns_cap: u32, port_cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let ns_entry = cap_entry(slot, ns_cap as usize);
    let ns_id = match ns_entry.object {
        CapObject::Namespace(id) => id,
        _ => return EBADF,
    };
    let port_entry = cap_entry(slot, port_cap_fd as usize);
    let port_id = match port_entry.object {
        CapObject::PortSend(id) | CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if ipc_namespace::ns_register(ns_id, port_id) { 0 } else { EINVAL }
}

/// New namespace API: publish `name` below `ns_cap`, allowing a namespace to
/// contain multiple services such as audio/server and audio/midi.
pub(super) fn sys_ns_register_named(ns_cap: u32, name_ptr: u64, port_cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let ns_id = match cap_entry(slot, ns_cap as usize).object { CapObject::Namespace(id) => id, _ => return EBADF };
    let port_id = match cap_entry(slot, port_cap_fd as usize).object { CapObject::PortSend(id) | CapObject::PortRecv(id) => id, _ => return EBADF };
    let mut name = [0u8; ipc_namespace::NS_NAME_LEN];
    let n = match copy_user_str(name_ptr, &mut name) { Ok(n) => n, Err(_) => return EFAULT };
    if ipc_namespace::ns_register_named(ns_id, &name[..n], port_id) { 0 } else { EINVAL }
}

/// New namespace API: look up `name` within `ns_cap` instead of the legacy
/// global name table and return a derived PortSend capability through `out`.
pub(super) fn sys_ns_lookup_in(ns_cap: u32, name_ptr: u64, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let ns_id = match cap_entry(slot, ns_cap as usize).object { CapObject::Namespace(id) => id, _ => return EBADF };
    let mut name = [0u8; ipc_namespace::NS_NAME_LEN];
    let n = match copy_user_str(name_ptr, &mut name) { Ok(n) => n, Err(_) => return EFAULT };
    let port_id = match ipc_namespace::ns_lookup_in(ns_id, &name[..n]) { Some(id) => id, None => return ENOENT };
    ipc_port::port_send_addref(port_id);
    let cap = match alloc_cap(slot) { Some(cap) => cap, None => { ipc_port::port_close_send(port_id); return -12; } };
    set_cap_entry(slot, cap, CapEntry { object: CapObject::PortSend(port_id), rights: CAP_WRITE | CAP_TRANSFER | CAP_DUP });
    if copy_to_user(out_ptr, &(cap as u32).to_le_bytes()).is_err() {
        // 存量修复:失败路径归还 send 引用(此前泄漏,send_refs>0 使端口
        // 永释放不了)。
        set_cap_entry(slot, cap, CapEntry::free());
        ipc_port::port_close_send(port_id);
        return EFAULT;
    }
    cap as i32
}

// -----------------------------------------------------------------------
// 788 — ns_lookup(name_ptr, out_cap_ptr) -> i32
// -----------------------------------------------------------------------
pub(super) fn sys_ns_lookup(name_ptr: u64, out_cap_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut name_buf = [0u8; 64];
    let n = match copy_user_str(name_ptr, &mut name_buf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let port_id = match ipc_namespace::ns_lookup(&name_buf[..n]) {
        Some(id) => id,
        None => return ENOENT,
    };
    ipc_port::port_send_addref(port_id);
    let new_cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_port::port_close_send(port_id);
            return ENOMEM;
        }
    };
    set_cap_entry(slot, new_cap, CapEntry {
        object: CapObject::PortSend(port_id),
        rights: CAP_WRITE | CAP_TRANSFER | CAP_DUP,
    });
    if out_cap_ptr != 0 {
        if copy_to_user(out_cap_ptr, &(new_cap as u32).to_le_bytes()).is_err() {
            set_cap_entry(slot, new_cap, CapEntry::free());
            ipc_port::port_close_send(port_id);
            return EFAULT;
        }
    }
    new_cap as i32
}

// -----------------------------------------------------------------------
// 790 — ns_list(buf_ptr, buf_len) -> count
//   Each entry: [name: [u8; 64]] = 64 bytes
// -----------------------------------------------------------------------
pub(super) fn sys_ns_list(buf_ptr: u64, buf_len: u32) -> i32 {
    const ENTRY_SIZE: usize = 64;
    let max_entries = (buf_len as usize) / ENTRY_SIZE;
    let names = ipc_namespace::ns_list(max_entries);
    let count = names.len();
    for (i, name) in names.iter().enumerate() {
        let _ = copy_to_user(buf_ptr + (i * ENTRY_SIZE) as u64, name);
    }
    count as i32
}

// -----------------------------------------------------------------------
// 793 — ns_list_ex(buf, buf_len)：含 kind/port/meta 的条目（128B/条，
// NS_LEX_* 布局；Phase Q 原生 roster）。
// -----------------------------------------------------------------------
pub(super) fn sys_ns_list_ex(buf_ptr: u64, buf_len: u32) -> i32 {
    const ENTRY_SIZE: usize = abi::ipc::NS_LIST_EX_SIZE;
    let max_entries = (buf_len as usize) / ENTRY_SIZE;
    let entries = ipc_namespace::ns_list_ex(max_entries);
    for (i, e) in entries.iter().enumerate() {
        let _ = copy_to_user(buf_ptr + (i * ENTRY_SIZE) as u64, e);
    }
    entries.len() as i32
}

// -----------------------------------------------------------------------
// 787 — ns_unregister(ns_cap)
// -----------------------------------------------------------------------
pub(super) fn sys_ns_unregister(ns_cap: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let ns_entry = cap_entry(slot, ns_cap as usize);
    let ns_id = match ns_entry.object {
        CapObject::Namespace(id) => id,
        _ => return EBADF,
    };
    ipc_namespace::ns_unregister(ns_id);
    0
}

// -----------------------------------------------------------------------
// 850 — cap_close
// -----------------------------------------------------------------------
pub(super) fn sys_cap_close(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    // 存量修复:此前只释放 Port/Signal/Shm/Namespace——File/Socket/TimerFd/
    // Pty 的内核对象从不释放(全局槽位泄漏、引用计数失衡)。完整析构在
    // sys_io::cap_close(含 flock 释放 + vfs::close + socket/timerfd/pty 关闭)。
    // 端口 cap 仍只关自己的一面(存量修复:cap_clone 只 addref 单面,双面
    // close 会把 send_refs 下溢,端口永释放不了)。
    super::sys_io::cap_close(&entry.object);
    set_cap_entry(slot, cap_fd as usize, CapEntry::free());
    0
}

// -----------------------------------------------------------------------
// 849 — cap_clone
// -----------------------------------------------------------------------
pub(super) fn sys_cap_clone(cap_fd: u32) -> i32 {
    sys_cap_clone_rights(cap_fd, u32::MAX)
}

/// Duplicate a capability while retaining only requested rights.
pub(super) fn sys_cap_clone_rights(cap_fd: u32, requested_rights: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    if entry.rights & CAP_DUP == 0 {
        return EPERM;
    }
    // 存量修复(安全):此前只对 Port/Signal/Shm/Namespace addref,File/
    // Socket/TimerFd/Pty 的 cap 克隆不增引用计数——原 cap 关闭后全局槽位
    // 被释放并被别的进程复用,克隆出的 cap 读到别的进程的文件/套接字。
    // 统一走 sys_io::cap_dup(与 dup/fork 同一路径)。
    // 先占 cap 号再 addref:alloc 失败时无需回滚已加的引用。
    let new_cap = match alloc_cap(slot) {
        Some(c) => c,
        None => return ENOMEM,
    };
    super::sys_io::cap_dup(&entry.object);
    set_cap_entry(slot, new_cap, CapEntry { object: entry.object, rights: entry.rights & requested_rights });
    new_cap as i32
}

// -----------------------------------------------------------------------
// 856 — cap_get_type
//   0=none, 1=PortSend, 2=PortRecv, 3=Signal, 4=ShmRegion, 5=Namespace
// -----------------------------------------------------------------------
pub(super) fn sys_cap_get_type(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    match entry.object {
        CapObject::None => 0,
        CapObject::PortSend(_) => 1,
        CapObject::PortRecv(_) => 2,
        CapObject::Signal(_) => 3,
        CapObject::ShmRegion(_) => 4,
        CapObject::Mq(_) => 5,
        CapObject::Namespace(_) => 5,
        CapObject::Sandbox(_) => 6,
        CapObject::File(_) => abi::security::CAP_TYPE_FILE as i32,
        CapObject::PtyMaster(_) => abi::security::CAP_TYPE_PTY_MASTER as i32,
        CapObject::PtySlave(_) => abi::security::CAP_TYPE_PTY_SLAVE as i32,
        CapObject::TimerFd(_) => abi::security::CAP_TYPE_TIMERFD as i32,
        CapObject::Socket(_) => abi::security::CAP_TYPE_SOCKET as i32,
        CapObject::Stdin => abi::security::CAP_TYPE_STDIN as i32,
        CapObject::Stdout => abi::security::CAP_TYPE_STDOUT as i32,
        CapObject::Stderr => abi::security::CAP_TYPE_STDERR as i32,
        CapObject::None => 0,
    }
}

// -----------------------------------------------------------------------
// 774 — port_setopt(cap_fd, opt)
//   opt=PORT_OPT_STREAM(1): stream mode  opt=PORT_OPT_MSG(2): message mode
// -----------------------------------------------------------------------
pub(super) fn sys_port_setopt(cap_fd: u32, opt: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortSend(id) | CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    match ipc_port::port_setopt(port_id, opt) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

// -----------------------------------------------------------------------
// 773 — port_accept: accept a pending connection, returns new port cap_fd
// 773 — 
// -----------------------------------------------------------------------
pub(super) fn sys_port_accept(cap_fd: u32, _out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    match ipc_port::port_accept(port_id) {
        Some(new_port_id) => {
            let new_cap = match alloc_cap(slot) {
                Some(c) => c,
                None => {
                    ipc_port::port_close_recv(new_port_id);
                    ipc_port::port_close_send(new_port_id);
                    return -12;
                }
            };
            set_cap_entry(slot, new_cap, CapEntry {
                object: CapObject::PortRecv(new_port_id),
                rights: CAP_READ | CAP_WRITE | CAP_TRANSFER | CAP_DUP,
            });
            new_cap as i32
        }
        None => EAGAIN,
    }
}

// -----------------------------------------------------------------------
// 776 — port_create_ex(rt_class, flags)：flags 位 0 = 抢占式并发流
//（Phase F）。抢占端口仅 root 可创建（优先级写权限门控的创建侧）；
// 抢占与 Stream 纪律互斥（流视图永不参与抢占）。
// -----------------------------------------------------------------------
pub(super) fn sys_port_create_ex(rt_class: u32, flags: u32) -> i32 {
    if flags & ipc_port::PORT_FLAG_PREEMPT != 0 && !crate::security::current().is_root() {
        return EPERM;
    }
    let port_id = match ipc_port::port_create_ex(
        match rt_class {
            0 => ipc_port::RtClass::Control,
            1 => ipc_port::RtClass::Event,
            2 => ipc_port::RtClass::Audio,
            _ => return EINVAL,
        },
        flags,
    ) {
        Some(id) => id,
        None => return EINVAL,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            ipc_port::port_close_recv(port_id);
            ipc_port::port_close_send(port_id);
            return -12;
        }
    };
    set_cap_entry(slot, cap, CapEntry {
        object: CapObject::PortRecv(port_id),
        rights: CAP_READ | CAP_WRITE | CAP_TRANSFER | CAP_DUP,
    });
    cap as i32
}

// -----------------------------------------------------------------------
// 777 — port_send_ex(cap, msg, len, caps, caps_len, band)：按带发送
//（Phase F）。band>0 需要 root（优先级写权限门控）且端口为抢占式；
// band=0 等价 port_send。
// -----------------------------------------------------------------------
pub(super) fn sys_port_send_ex(
    cap_fd: u32,
    msg_ptr: u64,
    msg_len: u32,
    caps_ptr: u64,
    caps_len: u32,
    band: u32,
) -> i32 {
    if band != 0 {
        if !crate::security::current().is_root() {
            return EPERM;
        }
        if band as usize >= ipc_port::PORT_BANDS {
            return EINVAL;
        }
    }
    // 复用 port_send 的构帧逻辑，入队走带分列。
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let port_id = match cap_entry(slot, cap_fd as usize).object {
        CapObject::PortSend(id) | CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if cap_entry(slot, cap_fd as usize).rights & CAP_WRITE == 0 {
        return EPERM;
    }
    let mut buf = [0u8; 4096];
    if msg_len as usize > ipc_port::PORT_MSG_MAX {
        return EMSGSIZE;
    }
    let n = msg_len as usize;
    if n > 0 && copy_from_user(msg_ptr, &mut buf[..n]).is_err() {
        return EFAULT;
    }
    stamp_wire_sender(port_id, &mut buf[..n]);
    let mut caps = alloc::vec::Vec::new();
    if caps_len != 0 {
        if caps_len as usize > ipc_port::PORT_CAP_MAX {
            return EINVAL;
        }
        if check_user_ptr(caps_ptr, (caps_len as u64) * 4).is_err() {
            return EFAULT;
        }
        let mut raw = [0u8; ipc_port::PORT_CAP_MAX * 4];
        if copy_from_user(caps_ptr, &mut raw[..caps_len as usize * 4]).is_err() {
            return EFAULT;
        }
        if caps.try_reserve(caps_len as usize).is_err() { return ENOMEM; }
        for bytes in raw[..caps_len as usize * 4].chunks_exact(4) {
            let attached = cap_entry(slot, u32::from_le_bytes(bytes.try_into().unwrap()) as usize);
            if attached.is_free() { return EBADF; }
            if attached.rights & CAP_TRANSFER == 0 { return EPERM; }
            caps.push(attached);
        }
    }
    let msg = ipc_port::PortMessage {
        msg_type: ipc_port::msg_type::DATA,
        data: buf[..n].to_vec(),
        caps,
        band: 0,
        // 发送者由内核填（客户端伪造不了），接收方出队后经 SYS_PORT_PEER 读回。
        sender: crate::sched::current_pid(),
    };
    match ipc_port::port_enqueue_band(port_id, msg, band) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

// -----------------------------------------------------------------------
// SYS_PORT_PEER (778):最近一次出队消息的发送者 pid
// -----------------------------------------------------------------------
// 共享服务端口(如 svc:ui)上多个客户端会往同一条队列里写,接收方受理完
// 一条消息后需要知道"这条是谁发的"才能把回复投回去。内核在 send 时
// 按 current_pid 记录 sender,出队时落在 Port::last_sender,这里读回。
//
// 参数:arg0 = recv 侧 cap fd;arg1 = u32 输出指针。
// 返回:0 成功;-ESRCH 该端口还没收到过消息;-EBADF 不是 recv 端口;-EFAULT 坏指针。
pub(super) fn sys_port_peer(cap_fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    if check_user_ptr(out_ptr, 4).is_err() {
        return EFAULT;
    }
    match ipc_port::port_peer(port_id) {
        Some(pid) => {
            if copy_to_user(out_ptr, &pid.to_le_bytes()).is_err() {
                EFAULT
            } else {
                0
            }
        }
        None => ESRCH,
    }
}
