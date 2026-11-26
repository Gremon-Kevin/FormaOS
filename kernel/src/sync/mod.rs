// kernel/src/sync/mod.rs：内核同步原语模块入口
//
// 由 main.rs 通过 #[path] 属性以 `sync` 模块名引入。
// 各子模块统一通过 crate::sync::xxx 访问。
//
// 依赖关系（严格单向）：
//   core/arch/io.rs（asm） ??spinlock.rs
//   spinlock.rs
//   crate::sync::{SpinLock, Mutex, Condvar}
//   spinlock.rs -> crate::sync::{SpinLock, Mutex, Condvar}
pub mod condvar;
pub mod gate;
pub mod lockdep;
pub mod mutex;
pub mod rwlock;
pub mod spinlock;

pub use gate::BlockGate;
pub use rwlock::{RwLock, RwReadGuard, RwWriteGuard};
pub use spinlock::{SpinLock, SpinLockGuard};
