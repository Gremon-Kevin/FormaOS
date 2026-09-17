// src/core/sync/once.rs — 内核 Once（一次性初始化）
//
// 保证一个代码块在系统生命周期内只执行一次。
// 类似 std::sync::Once，no_std 实现。
//
// 用途示例：
//   static INIT: Once = Once::new();
//   INIT.call_once(|| { /* 只做一次的初始化 */ });

use crate::sync::spinlock::SpinLock;

pub struct Once {
    state: SpinLock<OnceState>,
}

#[derive(Clone, Copy, PartialEq)]
enum OnceState {
    Pending,
    Done,
}

impl Once {
    pub const fn new() -> Self {
        Once {
            state: SpinLock::new(OnceState::Pending),
        }
    }

    /// 如果尚未执行，则执行 `f`；否则直接返回。
    pub fn call_once<F: FnOnce()>(&self, f: F) {
        let mut g = self.state.lock();
        if *g == OnceState::Pending {
            *g = OnceState::Done;
            drop(g); // 释放锁再执行 f，允许 f 内部再次加锁
            f();
        }
    }

    pub fn is_completed(&self) -> bool {
        *self.state.lock() == OnceState::Done
    }
}
