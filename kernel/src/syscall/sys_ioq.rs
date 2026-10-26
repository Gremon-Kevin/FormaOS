// sys_ioq.rs — IOQ 统一 I/O 提交原语 (908)
//
// IOQ v2 契约:批量提交控制操作,完成事件以 CQE 消息发回 completion_port。
// 控制/数据分离:批量数据走 SHM 无锁环(libdevmgr),内核只碰门铃与内联
// 控制负载(≤4096);SEND_ZC 已撤销(见路线图"控制/数据分离"决策)。
//
// IoqOpV2 布局(32 字节,no_core 兼容):
//   [ 0]  kind      u8   0=SEND 1=RECV 2=DOORBELL
//   [ 1]  flags     u8   保留
//   [2..4] _pad     u16
//   [4..8] port_fd  u32  目标端口 cap fd
//   [8..16] cookie  u64  提交方回执,原样进 CQE
//   [16..24] ptr    u64  内联负载指针(SEND)/接收缓冲(RECV)
//   [24..28] len    u32
//   [28..32] _pad2  u32
//
// CQE 负载(16 字节):
//   [0..4]  submitted u32  实际成功数
//   [4..6]  fail_mask u16 第 i 位 = 批量内第 i 个 op 失败
//   [6..8]  _pad
//   [8..16] cookie0 u64   批量内首个 op 的 cookie(对账用)
//
// 批量最多 16 个操作(IOQ_MAX_BATCH);completion_port_fd=0 表示不要 CQE。

use super::{
    check_user_ptr, copy_from_user, copy_to_user, current_proc_slot, EAGAIN, EFAULT, EINVAL,
    EPERM, ESRCH,
};
use crate::ipc_port;
use crate::process::{self, CapEntry, CapObject, CAP_READ, CAP_WRITE};

const IOQ_MAX_BATCH: usize = 16;
const IOQ_OP_SIZE: usize = 32;

const IOQ_OP_SEND: u8 = 0;
const IOQ_OP_RECV: u8 = 1;
const IOQ_OP_DOORBELL: u8 = 2;

fn cap_entry(slot: usize, cap: usize) -> CapEntry {
    process::table_locked()[slot]
        .caps
        .get(cap)
        .cloned()
        .unwrap_or_else(CapEntry::free)
}

/// SYS_IOQ_SUBMIT(908): 批量提交操作,a=ops_ptr b=count c=completion_port_fd。
/// 返回实际成功数;部分失败不回滚,失败位图进 CQE。
/// completion_port_fd=0 表示不要 CQE;端口 id 由 Recv/Send cap 解析。
pub(super) fn sys_ioq_submit(ops_ptr: u64, count: u32, completion_port_fd: u32) -> i32 {
    if ops_ptr == 0 || count == 0 || count > IOQ_MAX_BATCH as u32 {
        return EINVAL;
    }
    let count = count as usize;
    let total = count * IOQ_OP_SIZE;
    if check_user_ptr(ops_ptr, total as u64).is_err() {
        return EFAULT;
    }

    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let completion_port = if completion_port_fd != 0 {
        match cap_entry(slot, completion_port_fd as usize).object {
            CapObject::PortRecv(id) | CapObject::PortSend(id) => id,
            _ => return EINVAL,
        }
    } else {
        0
    };

    let mut submitted = 0i32;
    let mut fail_mask: u16 = 0;
    let mut cookie0: u64 = 0;
    let mut have_cookie0 = false;

    for i in 0..count {
        let base = ops_ptr + (i * IOQ_OP_SIZE) as u64;
        let mut raw = [0u8; IOQ_OP_SIZE];
        if copy_from_user(base, &mut raw).is_err() {
            crate::idt::serial_hex_line("[S] ioq parse fail i=", i as u64);
            fail_mask |= 1 << i;
            continue;
        }
        let kind = raw[0];
        let port_fd = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let cookie = u64::from_le_bytes(raw[8..16].try_into().unwrap());
        let ptr = u64::from_le_bytes(raw[16..24].try_into().unwrap());
        let len = u32::from_le_bytes(raw[24..28].try_into().unwrap());

        let entry = cap_entry(slot, port_fd as usize);
        let port_id = match entry.object {
            CapObject::PortRecv(id) | CapObject::PortSend(id) => id,
            _ => {
                crate::idt::serial_hex_line("[S] ioq cap fail i=", i as u64);
                fail_mask |= 1 << i;
                continue;
            }
        };

        let ok = match kind {
            IOQ_OP_SEND => {
                let r = (|| {
                    if entry.rights & CAP_WRITE == 0 {
                        return false;
                    }
                    let n = (len as usize).min(4096);
                    let mut buf = [0u8; 4096];
                    if n > 0 && copy_from_user(ptr, &mut buf[..n]).is_err() {
                        return false;
                    }
                    let msg = ipc_port::PortMessage {
                        msg_type: ipc_port::msg_type::DATA,
                        data: buf[..n].to_vec(),
                        caps: alloc::vec::Vec::new(),
            band: 0,
        };
                    ipc_port::port_enqueue(port_id, msg).is_ok()
                })();
                // 临时诊断：SEND 失败原因定位（正式版移除）。
                if !r {
                    crate::idt::serial_hex_line("[S] ioqsend fail port=", port_id as u64);
                    crate::idt::serial_hex_line("[S] ioqsend len=", len as u64);
                }
                r
            }
            IOQ_OP_RECV => {
                if entry.rights & CAP_READ == 0 {
                    false
                } else if let Some(msg) = ipc_port::port_dequeue(port_id) {
                    let n = msg.data.len().min(len as usize);
                    if n > 0 && copy_to_user(ptr, &msg.data[..n]).is_err() {
                        false
                    } else {
                        true
                    }
                } else {
                    false
                }
            }
            IOQ_OP_DOORBELL => {
                if entry.rights & CAP_WRITE == 0 {
                    false
                } else {
                    let msg = ipc_port::PortMessage {
                        msg_type: ipc_port::msg_type::DATA,
                        data: alloc::vec::Vec::new(),
                        caps: alloc::vec::Vec::new(),
            band: 0,
        };
                    ipc_port::port_enqueue(port_id, msg).is_ok()
                }
            }
            _ => {
                crate::idt::serial_hex_line("[S] ioq unknown kind i=", i as u64);
                false
            }
        };
        if ok {
            submitted += 1;
            if !have_cookie0 {
                cookie0 = cookie;
                have_cookie0 = true;
            }
        } else {
            fail_mask |= 1 << i;
        }
    }

    // CQE:批量完成确认发回 completion_port(端口即统一唤醒/等待原语)。
    if completion_port != 0 {
        let mut cqe = [0u8; 16];
        cqe[0..4].copy_from_slice(&(submitted as u32).to_le_bytes());
        cqe[4..6].copy_from_slice(&(fail_mask).to_le_bytes());
        cqe[8..16].copy_from_slice(&cookie0.to_le_bytes());
        let msg = ipc_port::PortMessage {
            msg_type: ipc_port::msg_type::DATA,
            data: cqe.to_vec(),
            caps: alloc::vec::Vec::new(),
            band: 0,
        };
        let _ = ipc_port::port_enqueue(completion_port, msg);
    }

    submitted
}

/// SYS_IOQ_EAGAIN 帮助:RECV 无数据时 op 视为失败(进 fail_mask),
/// 与 v1 的"部分提交"语义一致;调用方以 CQE/poll 复检。
const _: i32 = EAGAIN;
const _: i32 = EPERM;
