// sys_ipc.rs — IPC syscall implementations (320-343)
//
// Syscall numbers:
//   320  port_create(rt_class) -> cap_fd
//   321  port_send(cap_fd, msg_ptr, msg_len, caps_ptr, caps_len) -> i32
//   322  port_recv(cap_fd, msg_ptr, msg_len, caps_ptr, caps_len) -> i32
//   323  port_tryrecv(cap_fd, msg_ptr, msg_len) -> i32
//   324  sig_create(init_count) -> cap_fd
//   325  sig_post(cap_fd) -> i32
//   326  sig_wait(cap_fd) -> i32
//   327  sig_trywait(cap_fd) -> i32
//   328  shm_create(size) -> cap_fd
//   329  shm_map(cap_fd) -> u64
//   330  shm_unmap(cap_fd) -> i32
//   331  shm_get_attrs(cap_fd, out_ptr) -> i32
//   332  shm_resize(cap_fd, new_size) -> i32
//   333  ns_create(name_ptr) -> cap_fd
//   334  ns_register(ns_cap, port_cap_fd) -> i32
//   335  ns_lookup(name_ptr, out_cap_ptr) -> i32
//   336  ns_list(buf_ptr, buf_len) -> i32
//   337  ns_unregister(ns_cap) -> i32
//   338  cap_close(cap_fd) -> i32
//   339  cap_clone(cap_fd) -> new_cap_fd
//   340  cap_get_type(cap_fd) -> i32
//   341  port_setopt(cap_fd, opt) -> i32
//   342  port_accept(cap_fd, out_ptr) -> i32
//   343  port_poll(cap_fd) -> i32

use super::{
    block_and_restart_syscall, check_user_ptr, copy_from_user, copy_to_user, copy_user_str, current_proc_slot,
    EAGAIN, EBADF, EFAULT, EINVAL, ENOENT, ENOMEM, ENOSYS, EPERM, EMSGSIZE,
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
    if let Some(i) = procs[slot].caps.iter().position(|e| e.is_free()) {
        procs[slot].caps[i] = CapEntry {
            object: process::CapObject::None,
            rights: 0,
        };
        return Some(i);
    }
    procs[slot].caps.try_reserve(1).ok()?;
    procs[slot].caps.push(CapEntry {
        object: process::CapObject::None,
        rights: 0,
    });
    Some(procs[slot].caps.len() - 1)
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
// 320 — port_create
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
    let slot = current_proc_slot();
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
// 321 — port_send
// -----------------------------------------------------------------------
pub(super) fn sys_port_send(
    cap_fd: u32,
    msg_ptr: u64,
    msg_len: u32,
    caps_ptr: u64,
    caps_len: u32,
) -> i32 {
    let slot = current_proc_slot();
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
    };
    match ipc_port::port_enqueue(port_id, msg) {
        Ok(()) => 0,
        Err(e) => {
            crate::idt::serial_hex_line("[S] send err pid=", crate::sched::current_pid() as u64);
            e
        }
    }
}

// -----------------------------------------------------------------------
// 322 — port_recv (blocking)
// -----------------------------------------------------------------------
/// 双检命中后恢复当前线程的调度状态(此前标记为 Blocked 以等待 port 唤醒)。
fn unblock_port_recv_waiter(pid: u32) {
    let cur_tid = crate::sched::current_tid();
    let mut procs = process::table_locked();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
            if t.state == process::ThreadState::Blocked {
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                t.state = process::ThreadState::Runnable;
            }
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
    let slot = current_proc_slot();
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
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
                if n > 0 { let _ = copy_to_user(msg_ptr, &msg.data[..n]); }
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
            if n > 0 { let _ = copy_to_user(msg_ptr, &msg.data[..n]); }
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
                if n > 0 { let _ = copy_to_user(msg_ptr, &msg.data[..n]); }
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
// 323 — port_tryrecv (non-blocking)
// -----------------------------------------------------------------------
pub(super) fn sys_port_tryrecv(cap_fd: u32, msg_ptr: u64, msg_len: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, cap_fd as usize);
    let port_id = match entry.object {
        CapObject::PortRecv(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    match ipc_port::port_dequeue(port_id) {
        Some(msg) => {
            let n = msg.data.len().min(msg_len as usize);
            if n > 0 && copy_to_user(msg_ptr, &msg.data[..n]).is_err() {
                return EFAULT;
            }
            n as i32
        }
        None => EAGAIN,
    }
}

// -----------------------------------------------------------------------
// 343 — port_poll (blocking until message available)
// -----------------------------------------------------------------------
pub(super) fn sys_port_poll(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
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
// 324 — sig_create
// -----------------------------------------------------------------------
pub(super) fn sys_sig_create(init_count: u32) -> i32 {
    let sig_id = match ipc_signal::signal_create_with_count(init_count) {
        Some(id) => id,
        None => return -12,
    };
    let slot = current_proc_slot();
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
// 325 — sig_post
// -----------------------------------------------------------------------
pub(super) fn sys_sig_post(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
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
// 326 — sig_wait (blocking)
// -----------------------------------------------------------------------
pub(super) fn sys_sig_wait(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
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
        let mut procs = process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                if t.state == process::ThreadState::Blocked {
                    t.ipc_wait_kind = 0;
                    t.ipc_wait_id = 0;
                    t.state = process::ThreadState::Runnable;
                }
            }
        }
        drop(procs);
        return 0;
    }
    block_and_restart_syscall()
}

// -----------------------------------------------------------------------
// 327 — sig_trywait (non-blocking)
// -----------------------------------------------------------------------
pub(super) fn sys_sig_trywait(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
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
// 328 — shm_create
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
    let slot = current_proc_slot();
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
// 329 — shm_map (returns u64 virtual address)
// -----------------------------------------------------------------------
pub(super) fn sys_shm_map(cap_fd: u32) -> u64 {
    let slot = current_proc_slot();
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
// 330 — shm_unmap
// -----------------------------------------------------------------------
pub(super) fn sys_shm_unmap(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, cap_fd as usize);
    let shm_id = match entry.object {
        CapObject::ShmRegion(id) => id,
        _ => return EBADF,
    };
    if ipc_shm::shm_unmap_current(shm_id) { 0 } else { EBADF }
}

// -----------------------------------------------------------------------
// 331 — shm_get_attrs: out_ptr receives [phys: u64, size: u64]
// -----------------------------------------------------------------------
pub(super) fn sys_shm_get_attrs(cap_fd: u32, out_ptr: u64) -> i32 {
    let slot = current_proc_slot();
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
    let slot = current_proc_slot();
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
// 332 — shm_resize (stub)
// -----------------------------------------------------------------------
pub(super) fn sys_shm_resize(_cap_fd: u32, _new_size: u64) -> i32 {
    ENOSYS
}

// -----------------------------------------------------------------------
// 333 — ns_create(name_ptr)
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
    let slot = current_proc_slot();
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
// 334 — ns_register(ns_cap, port_cap_fd) -> i32
// -----------------------------------------------------------------------
pub(super) fn sys_ns_register(ns_cap: u32, port_cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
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
    let slot = current_proc_slot();
    let ns_id = match cap_entry(slot, ns_cap as usize).object { CapObject::Namespace(id) => id, _ => return EBADF };
    let port_id = match cap_entry(slot, port_cap_fd as usize).object { CapObject::PortSend(id) | CapObject::PortRecv(id) => id, _ => return EBADF };
    let mut name = [0u8; ipc_namespace::NS_NAME_LEN];
    let n = match copy_user_str(name_ptr, &mut name) { Ok(n) => n, Err(_) => return EFAULT };
    if ipc_namespace::ns_register_named(ns_id, &name[..n], port_id) { 0 } else { EINVAL }
}

/// New namespace API: look up `name` within `ns_cap` instead of the legacy
/// global name table and return a derived PortSend capability through `out`.
pub(super) fn sys_ns_lookup_in(ns_cap: u32, name_ptr: u64, out_ptr: u64) -> i32 {
    let slot = current_proc_slot();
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
// 335 — ns_lookup(name_ptr, out_cap_ptr) -> i32
// -----------------------------------------------------------------------
pub(super) fn sys_ns_lookup(name_ptr: u64, out_cap_ptr: u64) -> i32 {
    let slot = current_proc_slot();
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
// 336 — ns_list(buf_ptr, buf_len) -> count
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
// 337 — ns_unregister(ns_cap)
// -----------------------------------------------------------------------
pub(super) fn sys_ns_unregister(ns_cap: u32) -> i32 {
    let slot = current_proc_slot();
    let ns_entry = cap_entry(slot, ns_cap as usize);
    let ns_id = match ns_entry.object {
        CapObject::Namespace(id) => id,
        _ => return EBADF,
    };
    ipc_namespace::ns_unregister(ns_id);
    0
}

// -----------------------------------------------------------------------
// 338 — cap_close
// -----------------------------------------------------------------------
pub(super) fn sys_cap_close(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    match &entry.object {
        CapObject::PortSend(id) => ipc_port::port_close_send(*id),
        // 每个端口 cap 只关自己的一面(存量修复:cap_clone 只 addref 单面,
        // 双面 close 会把 send_refs 下溢,端口永释放不了)。
        CapObject::PortRecv(id) => ipc_port::port_close_recv(*id),
        CapObject::Signal(id) => ipc_signal::signal_close(*id),
        CapObject::ShmRegion(id) => ipc_shm::shm_close(*id),
        CapObject::Namespace(id) => ipc_namespace::ns_close(*id),
        _ => {}
    }
    set_cap_entry(slot, cap_fd as usize, CapEntry::free());
    0
}

// -----------------------------------------------------------------------
// 339 — cap_clone
// -----------------------------------------------------------------------
pub(super) fn sys_cap_clone(cap_fd: u32) -> i32 {
    sys_cap_clone_rights(cap_fd, u32::MAX)
}

/// Duplicate a capability while retaining only requested rights.
pub(super) fn sys_cap_clone_rights(cap_fd: u32, requested_rights: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    if entry.rights & CAP_DUP == 0 {
        return EPERM;
    }
    match &entry.object {
        CapObject::PortSend(id) => ipc_port::port_send_addref(*id),
        CapObject::PortRecv(id) => ipc_port::port_recv_addref(*id),
        CapObject::Signal(id) => ipc_signal::signal_addref(*id),
        CapObject::ShmRegion(id) => ipc_shm::shm_addref(*id),
        CapObject::Namespace(id) => ipc_namespace::ns_addref(*id),
        _ => {}
    }
    let new_cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            // 存量修复:OOM 路径归还刚 addref 的引用。
            match &entry.object {
                CapObject::PortSend(id) => ipc_port::port_close_send(*id),
                CapObject::PortRecv(id) => ipc_port::port_close_recv(*id),
                CapObject::Signal(id) => ipc_signal::signal_close(*id),
                CapObject::ShmRegion(id) => ipc_shm::shm_close(*id),
                CapObject::Namespace(id) => ipc_namespace::ns_close(*id),
                _ => {}
            }
            return -12;
        }
    };
    set_cap_entry(slot, new_cap, CapEntry { object: entry.object, rights: entry.rights & requested_rights });
    new_cap as i32
}

// -----------------------------------------------------------------------
// 340 — cap_get_type
//   0=none, 1=PortSend, 2=PortRecv, 3=Signal, 4=ShmRegion, 5=Namespace
// -----------------------------------------------------------------------
pub(super) fn sys_cap_get_type(cap_fd: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, cap_fd as usize);
    match entry.object {
        CapObject::None => 0,
        CapObject::PortSend(_) => 1,
        CapObject::PortRecv(_) => 2,
        CapObject::Signal(_) => 3,
        CapObject::ShmRegion(_) => 4,
        CapObject::Namespace(_) => 5,
        _ => 0,
    }
}

// -----------------------------------------------------------------------
// 341 — port_setopt(cap_fd, opt)
//   opt=PORT_OPT_STREAM(1): stream mode  opt=PORT_OPT_MSG(2): message mode
// -----------------------------------------------------------------------
pub(super) fn sys_port_setopt(cap_fd: u32, opt: u32) -> i32 {
    let slot = current_proc_slot();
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
// 342 — port_accept: accept a pending connection, returns new port cap_fd
// 342 — 
// -----------------------------------------------------------------------
pub(super) fn sys_port_accept(cap_fd: u32, _out_ptr: u64) -> i32 {
    let slot = current_proc_slot();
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
