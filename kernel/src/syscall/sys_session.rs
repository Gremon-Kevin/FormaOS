//! 会话锁（`SYS_SESSION_LOCK`，763）。
//!
//! 锁屏状态只有一份真相，放在内核：`sessiond` 是唯一被允许改它的进程
//! （root，由 sysmgr 起），compd 只读——它不自己决定"该不该锁"，
//! 只负责在锁位为 1 时把 `role=lock` 的窗口画在最上层并切断其它窗口的输入。
//!
//! 这样 `role=lock` 就有了真实的权限判据：客户端伪造一个 lock 窗口，
//! 只要内核锁位是 0，compd 就拒绝（EPERM），而不是"谁先建谁锁屏"。

use core::sync::atomic::{AtomicU32, Ordering};

use super::{EINVAL, EPERM};

static LOCKED: AtomicU32 = AtomicU32::new(0);

/// op: 0 = 查询，1 = 锁定，2 = 解锁。
pub(super) fn sys_session_lock(op: u64) -> i32 {
    match op {
        0 => LOCKED.load(Ordering::SeqCst) as i32,
        1 | 2 => {
            if !crate::security::current().is_root() {
                return EPERM;
            }
            let v = if op == 1 { 1 } else { 0 };
            if op == 1 && LOCKED.load(Ordering::SeqCst) == 1 {
                return 0; // 幂等
            }
            LOCKED.store(v, Ordering::SeqCst);
            crate::println!("[session] locked={v}");
            0
        }
        _ => EINVAL,
    }
}

/// compd 用不着单独接口：它调 0 号 op 读。
pub fn is_locked() -> bool {
    LOCKED.load(Ordering::SeqCst) == 1
}
