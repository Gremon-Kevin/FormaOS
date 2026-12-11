// src/percpu.rs — per-CPU 状态（GS-base 定位），为 syscall/sysret 与后续 SMP 服务
//
// x86_64 用 GS 段基址寻址 per-CPU 数据。内核态用 IA32_GS_BASE，用户态另有一份
// IA32_KERNEL_GS_BASE；进入内核(syscall_entry)时执行 `swapgs` 把内核的 per-CPU 指针
// 换进 GS，返回用户态前再 `swapgs` 换回。
//
// 本阶段(单核)只有一份 PerCpu；阶段4 SMP 时每核一份，AP 各自 wrmsr 设置自己的 GS-base。
//
// syscall_entry(汇编) 会读 gs:[PERCPU_KRSP] 拿到内核栈顶、把用户 RSP 暂存到
// gs:[PERCPU_USER_RSP]，故这两个字段的偏移必须与汇编常量一致。

use core::arch::asm;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::security::Credentials;

/// per-CPU 块。字段偏移被 idt.rs 的 syscall_entry 汇编硬编码引用，改动需同步。
///   offset 0x00: kernel_rsp    —— 该 CPU 当前线程的内核栈顶（syscall 进入时切到此）
///   offset 0x08: user_rsp_save —— syscall 进入时暂存用户 RSP
///   offset 0x10: cpu_id
// P1: cache-line aligned (64B) so adjacent per-CPU instances never
// false-share on SMP. Field offsets are unchanged (align only rounds the
// struct size); the assembly constants below remain valid.
#[repr(C, align(64))]
pub struct PerCpu {
    pub kernel_rsp: u64,    // 0x00
    pub user_rsp_save: u64, // 0x08
    pub cpu_id: u32,        // 0x10
    pub _pad: u32,
    // KPTI 入口只依赖下面 4 个固定偏移（见 kti.rs 顶部说明）。顺序改动
    // 必须同步 idt_entry.rs 的汇编常量。
    pub kcr3: u64,          // 0x18 内核 PML4 物理地址（入口切 CR3 用）
    pub ucr3: u64,          // 0x20 当前线程用户 PD | PCID（出口切回用）
    pub entry_top: u64,     // 0x28 本核入口栈顶（出口复制 iret 帧用）
    pub scratch_rax: u64,   // 0x30 syscall 入口保存用户 rax
    // Scheduler/syscall hot state. These slots are intentionally isolated
    // from global locks: GS-base selects the owning CPU's instance.
    pub current_pid: AtomicU32,       // 0x18
    pub current_tid: AtomicU32,       // 0x1c
    pub slice_tick: AtomicU64,        // 0x20
    pub need_resched: AtomicBool,     // 0x28
    pub _sched_pad: [u8; 7],
    pub current_trapframe: AtomicU64, // 0x30
    pub in_idle: AtomicBool,          // 0x38：本核是否正在 idle 睡眠（idle_loop / pick_next idle）
    pub current_slot_pid: AtomicU32, // 0x40：懒缓存的"当前进程槽位"pid（pid 单调递增，匹配即有效）
    pub current_slot: AtomicU32,     // 0x44
    /// V8：本核当前进程凭据的 seqlock 缓存（避免每次 DAC 检查都取 PROCS）。
    /// 0x48.. 为新增字段；前面被汇编硬编码的偏移不变。
    pub creds_seq: AtomicU64,
    pub creds_pid: AtomicU32,
    pub _creds_pad: u32,
    pub creds: UnsafeCell<crate::security::Credentials>,
}

impl PerCpu {
    pub const fn new(cpu_id: u32) -> Self {
        PerCpu {
            kernel_rsp: 0,
            user_rsp_save: 0,
            cpu_id,
            _pad: 0,
            kcr3: 0,
            ucr3: 0,
            entry_top: 0,
            scratch_rax: 0,
            current_pid: AtomicU32::new(0),
            current_tid: AtomicU32::new(0),
            slice_tick: AtomicU64::new(0),
            need_resched: AtomicBool::new(false),
            _sched_pad: [0; 7],
            current_trapframe: AtomicU64::new(0),
            in_idle: AtomicBool::new(false),
            current_slot_pid: AtomicU32::new(0),
            current_slot: AtomicU32::new(0),
            creds_seq: AtomicU64::new(0),
            creds_pid: AtomicU32::new(0),
            _creds_pad: 0,
            creds: UnsafeCell::new(crate::security::Credentials::root()),
        }
    }
}

// 供 syscall_entry 汇编使用的字段偏移常量（必须与上面 repr(C) 布局一致）。
pub const PERCPU_KRSP: usize = 0x00;
pub const PERCPU_USER_RSP: usize = 0x08;

// 每核一份 PerCpu。索引即 cpu_id：[0]=BSP，[1..]=AP。
//
// **静态数组**（不是堆 Vec）：KPTI 的入口白名单要把这些页按链接地址映射进
// 每个用户 PD，静态块的虚拟地址就是物理地址，没有"堆页在哪"的问题。
struct StaticCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for StaticCell<T> {}

static PERCPU: [StaticCell<PerCpu>; crate::gdt::MAX_CPUS] =
    [const { StaticCell(UnsafeCell::new(PerCpu::new(0))) }; crate::gdt::MAX_CPUS];
static PERCPU_COUNT: AtomicU32 = AtomicU32::new(1);

// ---- MSR 辅助 ----------------------------------------------------------
pub const IA32_EFER: u32 = 0xC000_0080;
pub const IA32_STAR: u32 = 0xC000_0081;
pub const IA32_LSTAR: u32 = 0xC000_0082;
pub const IA32_FMASK: u32 = 0xC000_0084;
pub const IA32_FS_BASE: u32 = 0xC000_0100;
pub const IA32_GS_BASE: u32 = 0xC000_0101;
pub const IA32_KERNEL_GS_BASE: u32 = 0xC000_0102;

#[inline(always)]
pub unsafe fn rdmsr(msr: u32) -> u64 {
    let (hi, lo): (u32, u32);
    asm!("rdmsr", in("ecx") msr, out("edx") hi, out("eax") lo,
         options(nomem, nostack, preserves_flags));
    ((hi as u64) << 32) | (lo as u64)
}

#[inline(always)]
pub unsafe fn wrmsr(msr: u32, val: u64) {
    let lo = val as u32;
    let hi = (val >> 32) as u32;
    asm!("wrmsr", in("ecx") msr, in("edx") hi, in("eax") lo,
         options(nomem, nostack, preserves_flags));
}

/// 初始化 BSP 的 per-CPU 块并把其地址写入 IA32_GS_BASE（内核态 GS）。
/// KERNEL_GS_BASE 也指向同一块，这样即便 swapgs 状态不确定也不会取到野指针。
pub fn init_bsp() {
    unsafe {
        (*PERCPU[0].0.get()).cpu_id = 0;
        let ptr = PERCPU[0].0.get() as u64;
        wrmsr(IA32_GS_BASE, ptr);
        wrmsr(IA32_KERNEL_GS_BASE, ptr);
    }
}

/// 已发布的 per-CPU 槽位数量（≥1）。
pub fn count() -> usize {
    PERCPU_COUNT.load(Ordering::Acquire) as usize
}

/// 第 `cpu` 个槽的地址与大小（KPTI 白名单用）。
pub fn slot_range(cpu: usize) -> (u64, usize) {
    let p = PERCPU[cpu.min(crate::gdt::MAX_CPUS - 1)].0.get();
    (p as u64, core::mem::size_of::<PerCpu>())
}

/// KPTI 初始化时写某个核的入口字段（不依赖 GS，可在别的核上写）。
pub fn set_cpu_kti(cpu: usize, kcr3: u64, entry_top: u64) {
    if cpu >= crate::gdt::MAX_CPUS {
        return;
    }
    unsafe {
        (*PERCPU[cpu].0.get()).kcr3 = kcr3;
        (*PERCPU[cpu].0.get()).entry_top = entry_top;
        (*PERCPU[cpu].0.get()).ucr3 = 0;
    }
}

/// 当前线程用户 PD | PCID（KPTI 出口用）。
pub fn set_ucr3(v: u64) {
    unsafe { (*current_ptr()).ucr3 = v }
}

pub fn ucr3() -> u64 {
    unsafe { (*current_ptr()).ucr3 }
}

/// 本核 KPTI 入口栈顶（出口把 iret 帧复制到这里）。
pub fn entry_top() -> u64 {
    unsafe { (*current_ptr()).entry_top }
}

/// 中断/异常入口把硬件帧源指针暂存在 scratch_rax（见 idt_entry 的
/// `mov gs:[0x30], rsp`）。仅用于坏帧取证。
pub fn entry_src_rsp() -> u64 {
    unsafe { (*current_ptr()).scratch_rax }
}

/// Allocate and freeze per-CPU slots before any AP can observe their address.
/// The vector is never resized after publication because every CPU stores a
/// direct GS-base pointer into its corresponding element.
pub fn prepare(cpu_count: usize) {
    let count = cpu_count.max(1).min(crate::gdt::MAX_CPUS);
    for cpu_id in 0..count {
        unsafe { (*PERCPU[cpu_id].0.get()).cpu_id = cpu_id as u32 };
        crate::kti::init_cpu(cpu_id as u32);
    }
    PERCPU_COUNT.store(count as u32, Ordering::Release);
    unsafe {
        let ptr = PERCPU[0].0.get() as u64;
        wrmsr(IA32_GS_BASE, ptr);
        wrmsr(IA32_KERNEL_GS_BASE, ptr);
    }
}

/// AP 在 ap_main 里调用：把自己的 GS-base 指向 PERCPU[cpu_id]。
/// 本阶段 AP 仅 park 在 idle、不进用户态，故不设 kernel_rsp（syscall 路径不触发）；
/// 设置 GS-base 是为了 park 期间若有中断能拿到自身 per-CPU 指针而非野指针。
pub fn init_ap(cpu_id: u32) {
    let id = cpu_id as usize;
    assert!(id < crate::gdt::MAX_CPUS, "AP cpu_id {} >= MAX_CPUS", id);
    unsafe {
        (*PERCPU[id].0.get()).cpu_id = cpu_id;
        let ptr = PERCPU[id].0.get() as u64;
        wrmsr(IA32_GS_BASE, ptr);
        wrmsr(IA32_KERNEL_GS_BASE, ptr);
    }
    crate::kti::init_cpu(cpu_id);
}

/// 记录当前 CPU（本阶段即 BSP）线程的内核栈顶，供 syscall 进入时切栈。
/// 与 gdt::set_kernel_stack(TSS.rsp0) 语义一致，需在每次线程切换/进入用户态时同步更新。
/// 注：本阶段只有 BSP 进用户态并触发 syscall，故固定操作 PERCPU[0]。
pub fn set_kernel_rsp(rsp: u64) {
    unsafe {
        (*current_ptr()).kernel_rsp = rsp;
    }
}

pub fn kernel_rsp() -> u64 {
    unsafe { (*current_ptr()).kernel_rsp }
}

pub fn cpu_id() -> u32 {
    unsafe { (*current_ptr()).cpu_id }
}

/// 读取指定 CPU 的当前线程（不变量检查用；PERCPU 尚未发布时返回 (0,0)）。
///
/// “一个线程同一时刻只能在一个核上跑”一旦被破坏，两个核就会用同一条
/// 内核栈，trap 帧互相覆盖 → iretq 弹出野 RIP。这里给 `set_current`
/// 提供唯一的交叉核对入口。
pub fn current_task_of(cpu: u32) -> (u32, u32) {
    let id = cpu as usize;
    if id >= count() {
        return (0, 0);
    }
    unsafe {
        let p = &*PERCPU[id].0.get();
        (
            p.current_pid.load(Ordering::Relaxed),
            p.current_tid.load(Ordering::Relaxed),
        )
    }
}

#[inline]
pub fn current_pid() -> u32 {
    unsafe { (*current_ptr()).current_pid.load(Ordering::Relaxed) }
}

#[inline]
pub fn current_tid() -> u32 {
    unsafe { (*current_ptr()).current_tid.load(Ordering::Relaxed) }
}

#[inline]
pub fn set_current_task(pid: u32, tid: u32) {
    unsafe {
        let cpu = &*current_ptr();
        cpu.current_pid.store(pid, Ordering::Relaxed);
        cpu.current_tid.store(tid, Ordering::Relaxed);
    }
}

/// Advance this CPU's scheduler quantum counter and return whether its slice
/// expired. No global cache line is touched on timer interrupts.
#[inline]
pub fn tick_slice(quantum: u64) -> bool {
    unsafe {
        let ticks = &(*current_ptr()).slice_tick;
        let next = ticks.fetch_add(1, Ordering::Relaxed) + 1;
        if next >= quantum {
            ticks.store(0, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

#[inline]
pub fn set_need_resched(value: bool) {
    unsafe { (*current_ptr()).need_resched.store(value, Ordering::Release); }
}

#[inline]
pub fn need_resched() -> bool {
    unsafe { (*current_ptr()).need_resched.load(Ordering::Acquire) }
}

#[inline]
pub fn set_current_trapframe(frame: u64) {
    unsafe { (*current_ptr()).current_trapframe.store(frame, Ordering::Release); }
}

#[inline]
pub fn current_trapframe() -> u64 {
    unsafe { (*current_ptr()).current_trapframe.load(Ordering::Acquire) }
}

/// 本核是否正睡在 idle（idle_loop 的 sti;hlt / pick_next 的空闲循环）。
/// tickless 下 AP 的 timer 唤醒路径靠它判断"应直接切到刚入队的线程"。
#[inline]
pub fn in_idle() -> bool {
    unsafe { (*current_ptr()).in_idle.load(Ordering::Acquire) }
}

#[inline]
pub fn set_in_idle(value: bool) {
    unsafe { (*current_ptr()).in_idle.store(value, Ordering::Release); }
}

/// 懒缓存的"当前进程槽位"：(pid, slot) 对。进程表槽位在 Free 标记后仍稳定，
/// pid 单调递增不复用，故 pid 匹配即可免锁复用槽位，避免每次 syscall 都
/// 对进程表做线性遍历。跨核迁移时新核缓存未命中会重新计算并更新。
#[inline]
pub fn cached_proc_slot() -> Option<(u32, usize)> {
    unsafe {
        let cpu = &*current_ptr();
        let pid = cpu.current_slot_pid.load(Ordering::Relaxed);
        let slot = cpu.current_slot.load(Ordering::Relaxed);
        if pid == 0 { None } else { Some((pid, slot as usize)) }
    }
}

#[inline]
pub fn set_cached_proc_slot(pid: u32, slot: usize) {
    unsafe {
        let cpu = &*current_ptr();
        cpu.current_slot_pid.store(pid, Ordering::Relaxed);
        cpu.current_slot.store(slot as u32, Ordering::Relaxed);
    }
}

#[inline(always)]
/// V8：读取本核当前进程凭据缓存。缓存 pid 与 current_pid 不匹配、或正在
/// 写入（seq 为奇数）时返回 None，调用方回退到进程表（冷路径）。
pub fn current_creds() -> Option<Credentials> {
    unsafe {
        let c = &*current_ptr();
        let pid = c.current_pid.load(Ordering::Relaxed);
        if pid == 0 {
            return None;
        }
        loop {
            let s1 = c.creds_seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                core::hint::spin_loop();
                continue;
            }
            if c.creds_pid.load(Ordering::Relaxed) != pid {
                return None;
            }
            let creds = core::ptr::read_volatile(c.creds.get());
            if c.creds_seq.load(Ordering::Acquire) == s1 {
                return Some(creds);
            }
        }
    }
}

/// 发布本核当前进程的凭据（上下文切换时调用）。
pub fn publish_creds(pid: u32, creds: Credentials) {
    unsafe { write_creds(current_ptr(), pid, creds) }
}

/// 进程凭据变更后刷新所有正在运行该进程的 CPU 缓存（setuid/exec/登录迁移）。
/// 不在调用方持锁时反取 PROCS：本函数只碰 per-CPU 槽。
pub fn refresh_creds_for(pid: u32, creds: Credentials) {
    if pid == 0 {
        return;
    }
    for i in 0..count() {
        unsafe {
            let slot = &*PERCPU[i].0.get();
            if slot.current_pid.load(Ordering::Relaxed) == pid {
                write_creds(slot as *const PerCpu as *mut PerCpu, pid, creds);
            }
        }
    }
}

unsafe fn write_creds(c: *mut PerCpu, pid: u32, creds: Credentials) {
    let c = &*c;
    c.creds_seq.fetch_add(1, Ordering::AcqRel);
    c.creds_pid.store(pid, Ordering::Relaxed);
    core::ptr::write_volatile(c.creds.get(), creds);
    c.creds_seq.fetch_add(1, Ordering::Release);
}

unsafe fn current_ptr() -> *mut PerCpu {
    // Interrupt/syscall handlers may run with the user GS value restored.
    // KERNEL_GS_BASE is stable across swapgs and is the authoritative slot.
    let base = rdmsr(IA32_KERNEL_GS_BASE);
    if base == 0 {
        PERCPU[0].0.get()
    } else {
        base as *mut PerCpu
    }
}
