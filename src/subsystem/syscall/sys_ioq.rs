// sys_ioq.rs — IOQ 批量 IPC 系统调用 (908-910)
//
// IOQ (I/O Queue) 允许批量提交多个 IPC 操作，减少 syscall 开销。
// 适用于高频数据面场景（音频/视频帧传输、AI 推理管道）。
//
// IoqOp 结构（28 字节，no_core 兼容）：
//   [ 0.. 4) kind     u8   0=SEND, 1=RECV, 2=SEND_ZC
//   [ 4.. 8) _pad     [u8;3]
//   [ 8..12) port_fd  u32
//   [12..20) data_ptr u64
//   [20..24) data_len u32
//   [24..28) _pad2    u32
//
// 每个批量最多 16 个操作（IOQ_MAX_BATCH）。

use super::{
    block_and_restart_syscall, check_user_ptr, copy_from_user, copy_to_user, current_proc_slot,
    EAGAIN, EBADF, EFAULT, EINVAL, EPERM, EPIPE,
};
use crate::ipc_port;
use crate::process::{CapEntry, CapObject, CAP_READ, CAP_WRITE};
use crate::{process, sched};

const IOQ_MAX_BATCH: usize = 16;
const IOQ_OP_SIZE: usize = 28;

const IOQ_OP_SEND: u8 = 0;
const IOQ_OP_RECV: u8 = 1;
const IOQ_OP_SEND_ZC: u8 = 2;

fn cap_entry(slot: usize, cap: usize) -> CapEntry {
    process::table_locked()[slot]
        .caps
        .get(cap)
        .cloned()
        .unwrap_or_else(CapEntry::free)
}

/// SYS_IOQ_SUBMIT(908): 批量提交 IPC 操作。
/// a = ops_ptr (指向 IoqOp 数组), b = count, c = completion_sig_fd
/// 返回实际提交数；EAGAIN 表示部分操作因队列满/无数据而失败（已提交部分不回滚）。
pub(super) fn sys_ioq_submit(ops_ptr: u64, count: u32, completion_sig_fd: u32) -> i32 {
    if ops_ptr == 0 || count == 0 || count > IOQ_MAX_BATCH as u32 {
        return EINVAL;
    }
    let count = count as usize;
    let total = count * IOQ_OP_SIZE;
    if check_user_ptr(ops_ptr, total as u64).is_err() {
        return EFAULT;
    }

    let slot = current_proc_slot();
    let mut ops = alloc::vec::Vec::with_capacity(count);
    let mut ptr = ops_ptr;
    for _ in 0..count {
        let mut raw = [0u8; IOQ_OP_SIZE];
        if copy_from_user(ptr, &mut raw).is_err() {
            return EFAULT;
        }
        let kind = raw[0];
        let port_fd = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let data_ptr = u64::from_le_bytes(raw[12..20].try_into().unwrap());
        let data_len = u32::from_le_bytes(raw[20..24].try_into().unwrap());
        ops.push((kind, port_fd, data_ptr, data_len));
        ptr += IOQ_OP_SIZE as u64;
    }

    let mut submitted = 0i32;
    for (kind, port_fd, data_ptr, data_len) in ops {
        let entry = cap_entry(slot, port_fd as usize);
        let port_id = match entry.object {
            CapObject::PortSend(id) | CapObject::PortRecv(id) => id,
            _ => continue,
        };

        match kind {
            IOQ_OP_SEND | IOQ_OP_SEND_ZC => {
                if entry.rights & CAP_WRITE == 0 {
                    continue;
                }
                let n = (data_len as usize).min(4096);
                let mut buf = [0u8; 4096];
                if n > 0 && copy_from_user(data_ptr, &mut buf[..n]).is_err() {
                    continue;
                }
                let msg = ipc_port::PortMessage {
                    msg_type: ipc_port::msg_type::DATA,
                    data: buf[..n].to_vec(),
                    caps: alloc::vec::Vec::new(),
                };
                if ipc_port::port_enqueue(port_id, msg).is_ok() {
                    submitted += 1;
                }
            }
            IOQ_OP_RECV => {
                if entry.rights & CAP_READ == 0 {
                    continue;
                }
                if let Some(msg) = ipc_port::port_dequeue(port_id) {
                    let n = msg.data.len().min(data_len as usize);
                    if n > 0 {
                        let _ = copy_to_user(data_ptr, &msg.data[..n]);
                    }
                    submitted += 1;
                }
            }
            _ => continue,
        }
    }

    // 如果有 completion_sig_fd 且所有操作成功，post signal。
    if completion_sig_fd != 0 && submitted == count as i32 {
        let entry = cap_entry(slot, completion_sig_fd as usize);
        if let CapObject::Signal(sig_id) = entry.object {
            if entry.rights & CAP_WRITE != 0 {
                let _ = crate::ipc_signal::signal_post(sig_id);
            }
        }
    }

    submitted
}

/// SYS_IOQ_COMPLETE(909): 等待 IOQ 完成信号。
/// a = completion_sig_fd
/// 阻塞直到信号被 post（由 ioq_submit 在所有操作完成后触发）。
pub(super) fn sys_ioq_complete(completion_sig_fd: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, completion_sig_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    if crate::ipc_signal::signal_trywait(sig_id).is_ok() {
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
    if crate::ipc_signal::signal_trywait(sig_id).is_ok() {
        let mut procs = process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            let cur_tid = crate::sched::current_tid();
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                if t.state == process::ThreadState::Blocked {
                    t.ipc_wait_kind = 0;
                    t.ipc_wait_id = 0;
                    t.ipc_block_tick = 0;
                    t.state = process::ThreadState::Runnable;
                }
            }
        }
        drop(procs);
        return 0;
    }
    block_and_restart_syscall()
}

/// SYS_IOQ_POLL(910): 非阻塞查询 IOQ 完成信号。
/// a = completion_sig_fd
/// 返回 1=有完成, 0=无完成。
pub(super) fn sys_ioq_poll(completion_sig_fd: u32) -> i32 {
    let slot = current_proc_slot();
    let entry = cap_entry(slot, completion_sig_fd as usize);
    let sig_id = match entry.object {
        CapObject::Signal(id) => id,
        _ => return EBADF,
    };
    if entry.rights & CAP_READ == 0 {
        return EPERM;
    }
    if crate::ipc_signal::signal_trywait(sig_id).is_ok() {
        1
    } else {
        0
    }
}
