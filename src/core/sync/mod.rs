// src/core/sync/mod.rs ??内核同步原语模块入 ??
//
// 通 ??main.rs 中 ??#[path] 属性以 `sync` 模块名引入 ?
// 各子模块统一 ?crate::sync::xxx 访问 ?
//
// 依赖关系（严格单向） ?
//   core/arch/io.rs（asm） ??spinlock.rs
//   spinlock.rs          閳?mutex.rs / condvar.rs / rwlock.rs / once.rs
//   crate::sync::{SpinLock, Mutex, RwLock, Once, Condvar}
//   娴犺缍嶆稉濠傜湴濡€虫健         閳?
pub mod condvar;
pub mod mutex;
pub mod once;
pub mod rwlock;
pub mod spinlock;

pub use spinlock::{SpinLock, SpinLockGuard};
