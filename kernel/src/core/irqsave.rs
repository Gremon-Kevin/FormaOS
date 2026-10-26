// src/core/irqsave.rs — 关中断临界区原语（单一实现源）
//
// 2026-10-21 统一精简：`pushfq; pop; cli` 保存 / `push; popfq` 恢复
// 这一惯用此前在 dmesg.rs / klog.rs / sched.rs 各有一份局部函数，
// vmm.rs / vmm_cow.rs / vmm_kernel.rs 还有 5 处裸内联 asm 手抄——
// 语义相同却各自为政（极易在恢复路径上抄错成 sti 丢 IF）。统一到
// 本模块。
//
// 语义：save_cli() 返回调用时刻的 RFLAGS；restore(flags) 完整恢复
// （IF=0 期间嵌套调用安全：内层读到 0，恢复 0，不提前开中断）。
// 与 SpinLock 的差别：这里不取锁，只保证「关中断窗口内独占 CPU」，
// 适用于日志 ring、页表切换窗口等叶子路径。

/// Unsafe-cell 静态包装：单核下由「关中断」保证访问原子，不引入锁序。
/// unsafe impl Sync 由调用侧的访问纪律（save_cli/restore 配对）背书。
pub struct SyncCell<T>(core::cell::UnsafeCell<T>);
unsafe impl<T> Sync for SyncCell<T> {}
impl<T> SyncCell<T> {
    pub const fn new(value: T) -> Self {
        Self(core::cell::UnsafeCell::new(value))
    }
    pub fn get(&self) -> *mut T {
        self.0.get()
    }
}

#[inline]
pub fn save_cli() -> u64 {
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    flags
}

#[inline]
pub fn restore(flags: u64) {
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
}
