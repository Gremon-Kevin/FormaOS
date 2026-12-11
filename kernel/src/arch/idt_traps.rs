// -----------------------------------------------------------------------
use super::entry::TrapFrame;
use crate::println;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

// Crash dump helper
// -----------------------------------------------------------------------
// --- Minimal COM1 serial output for crash dumps ---------------------------
// Self-contained (no heap / no VGA / no CR3 dependency) so the panel survives
// even when the faulting context has a broken page table. QEMU is launched
// with `-serial file:...` so this ends up in a log file for headless debugging.
static SERIAL_READY: AtomicBool = AtomicBool::new(false);
/// COM1 是否真的存在。真机(尤其笔记本)常无串口:LSR 读回 0x00/0xFF
/// 时必须在首字节后关闭输出,否则每个字节最多 10 万次端口轮询,
/// 几百行 boot log 会把启动拖成秒级。
static SERIAL_PRESENT: AtomicBool = AtomicBool::new(true);
// Simple test-and-set spinlock to prevent interleaved output across CPUs.
// 曾长期定义但**从未被调用**：多核同时打诊断行会按字节交错
// （`[SMP] CPU 1 timer active` → `[SMP] CPUSMP] CPU 21U 3 tttiiimmmeerr…`），
// 直接把 smp/fputest 的断言打死。现在所有整行输出入口都过这把锁。
static SERIAL_LOCK: AtomicBool = AtomicBool::new(false);

#[inline(always)]
unsafe fn serial_lock() -> u64 {
    // 先关中断再抢锁：中断处理器里的同一条串口输出不能在"持锁者被打断"
    // 时自死锁。抢不到（另一个核在崩溃 dump 里持锁）也有上限——宁愿交错，
    // 不能在崩溃路径上死等。
    let flags: u64;
    core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
    for _ in 0..2_000_000u32 {
        if SERIAL_LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            return flags;
        }
        core::arch::asm!("pause");
    }
    flags
}

#[inline(always)]
unsafe fn serial_unlock(flags: u64) {
    SERIAL_LOCK.store(false, Ordering::Release);
    core::arch::asm!("push {}", "popfq", in(reg) flags);
}
unsafe fn serial_init() {
    if SERIAL_READY.load(Ordering::Relaxed) {
    // 早输出：先 serial_line 写 UART（最稳，不受 VGA/CR3 状态影响）。
        return;
    }
    use crate::io::outb;
    // IER 0x01 开数据可用中断；IRQ4 经 uartchan 投递。
outb(0x3F8 + 1, 0x01);
    outb(0x3F8 + 3, 0x80);
    outb(0x3F8 + 0, 0x03);
    outb(0x3F8 + 1, 0x00);
    outb(0x3F8 + 3, 0x03);
    outb(0x3F8 + 2, 0xC7);
    outb(0x3F8 + 4, 0x0B);
    // 探测:真实 16550 初始化后 LSR 至少 THRE(0x20) 为 1(QEMU 读 0x60)。
    // 0x00(无设备)或 0xFF(浮空)都视为无串口,后续所有输出直接丢弃。
    let lsr = crate::io::inb(0x3F8 + 5);
    SERIAL_PRESENT.store(lsr != 0x00 && lsr != 0xFF, Ordering::Relaxed);
    SERIAL_READY.store(true, Ordering::Relaxed);
}
unsafe fn serial_byte(b: u8) {
    use crate::io::{inb, outb};
    if !SERIAL_PRESENT.load(Ordering::Relaxed) {
        return;
    }
    // A missing or wedged UART must never stop kernel boot or crash handling.
    // 真机 UART 可能被 BIOS 禁用/流控卡住:有限轮询后丢字节,绝不无限等。
    for _ in 0..20_000u32 {
        if inb(0x3F8 + 5) & 0x20 != 0 {
            outb(0x3F8, b);
            return;
        }
    }
}
/// 单次串口输出上限。一个被写坏的 `&str`（尤其 fmt/日志路径上的
/// Arguments）如果 len 变成几 MB，会把整机拖在 COM1 上，日志也会被
/// 无意义的零/rodata 淹没（0005 §12.33.6 现场：17 MB 串口输出）。
/// 崩溃现场的单行文本远小于此，截断比整机卡死好。
const MAX_SERIAL_CALL: usize = 8192;

unsafe fn serial_str(s: &str) {
    // 诊断：被打印的文本缓冲区如果落在**内核栈帧**上，说明某块堆缓冲与
    // 内核栈同一物理帧——写日志就等于写栈（现场坏帧里出现整段串口文本
    // "…p follow_GP] ker…" 正是这个指纹）。
    #[cfg(not(test))]
    {
        let p = s.as_ptr() as u64;
        let phys = crate::vmm::win_to_phys(p).unwrap_or(p);
        if crate::pmm::kstack_frame_marked_in(phys) {
            static N: core::sync::atomic::AtomicU32 =
                core::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                serial_byte(b'!');
            }
        }
    }
    let bytes = s.as_bytes();
    let n = bytes.len().min(MAX_SERIAL_CALL);
    for &b in &bytes[..n] {
        serial_byte(b);
    }
    if n < bytes.len() {
        for &b in b"...[truncated]\r\n" {
            serial_byte(b);
        }
    }
}

/// 公开的纯文本诊断输出（无堆分配、无锁）：给"同核重入"这类必须
/// 在自旋之前给出可读调用点的路径使用。
pub fn serial_text(s: &str) {
    unsafe { serial_str(s) }
}

/// 公开的裸十六进制输出（无标签、无换行），配合 `serial_text` 拼一行。
pub fn serial_hex_value(v: u64) {
    unsafe { serial_hex(v) }
}

/// 整行互斥（见 SERIAL_LOCK）：跨核并发写 COM1 会按字节交错。
fn with_serial_lock(f: impl FnOnce()) {
    unsafe {
        let flags = serial_lock();
        f();
        serial_unlock(flags);
    }
}

/// Mirror console text to COM1. Unlike `serial_line`, this preserves prompts
/// and partial lines so a headless UEFI session remains fully observable.
pub fn serial_write(message: &str) {
    with_serial_lock(|| unsafe {
        serial_init();
        serial_str(message);
    });
}

pub fn serial_smp_line(cpu_id: u32, apic_id: u8) {
// SMP：本核崩溃时唤醒其他核做 crash_dump；VGA WRITER 串行化。
    with_serial_lock(|| unsafe {
        serial_init();
        serial_str("[SMP] CPU ");
        serial_dec(cpu_id as u64);
        serial_str(" (APIC ");
        serial_dec(apic_id as u64);
        serial_str(") online\r\n");
    });
}

pub fn serial_smp_tick(cpu_id: u32) {
    with_serial_lock(|| unsafe {
        serial_init();
        serial_str("[SMP] CPU ");
        serial_dec(cpu_id as u64);
        serial_str(" timer active\r\n");
    });
}

/// Write a short kernel diagnostic line to COM1.
///
/// This path intentionally does not touch VGA or allocation, so it remains
/// useful while diagnosing process startup and address-space transitions.
/// Every line is also mirrored into the dmesg ring buffer (INFO level),
/// giving the running system a readable log via syslog(103).
pub fn serial_line(message: &str) {
    crate::dmesg::log(crate::dmesg::LOG_INFO, message);
    with_serial_lock(|| unsafe {
        serial_init();
        serial_str(message);
        serial_str("\r\n");
    });
}

/// 无锁串口行：直接逐字节写 UART，不碰 `SERIAL_LOCK`。
///
/// 专用场景是"自旋等锁"探针：如果它去抢串口锁，而串口锁正是被冻结的那把，
/// 探针自己就会死在那——那样就永远看不到现场。最坏情况只是和别的输出交错，
/// 不会卡住。
pub fn serial_raw_hex_line(label: &str, value: u64) {
    unsafe {
        serial_init();
        for &b in label.as_bytes() {
            serial_byte(b);
        }
        serial_hex(value);
        serial_byte(b'\r');
        serial_byte(b'\n');
    }
}

pub fn klog_line(message: &str) {
// 早期 trap 入口：dmesg ring + klog pending 初始化，PIT tick 归零。
    crate::klog::log_line(message);
}

/// Emit one labelled hexadecimal value through COM1 without relying on VGA.
pub fn serial_hex_line(label: &str, value: u64) {
    with_serial_lock(|| unsafe {
        serial_init();
        serial_str(label);
        serial_hex(value);
        serial_str("\r\n");
    });
}

unsafe fn serial_hex(v: u64) {
    serial_str("0x");
    for i in (0..16).rev() {
        let nib = ((v >> (i * 4)) & 0xF) as u8;
        serial_byte(if nib < 10 {
            b'0' + nib
        } else {
            b'a' + nib - 10
        });
    }
}
unsafe fn serial_dec(mut v: u64) {
    if v == 0 {
        serial_byte(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 0;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        i += 1;
    }
    while i > 0 {
        i -= 1;
        serial_byte(buf[i]);
    }
}

/// 入口帧取证：坏 SS 时打印入口栈源帧与硬件压栈的 SS。
///
/// 判定：
///   * `hw_ss != 0x1B` ⇒ CPU 压栈时用户 SS 寄存器就是坏的（硬件状态问题）；
///   * `hw_ss == 0x1B` 而 `frame_ss` 坏 ⇒ 入口栈副本被踩（碰撞/复制问题）。
pub(crate) fn dump_entry_src(
    cpu: u32,
    top: u64,
    ksp: u64,
    frame_ss: u64,
    pid: u32,
    tid: u32,
) {
    use core::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 4 {
        return;
    }
    // 优先用入口 stub 记录的真实源指针；不在本核入口栈范围内则回退 top-8。
    let er = crate::percpu::entry_src_rsp();
    let in_stack = er != 0 && er <= top && er >= top.wrapping_sub(96);
    let hw_ss = unsafe {
        let a = if in_stack { er + 88 } else { top.wrapping_sub(8) };
        core::ptr::read_volatile(a as *const u64)
    };
    // Irq/0x23: a=top, b=入口源指针(或0), c=硬件压栈的 SS
    crate::diag::emit(
        crate::diag::Domain::Irq,
        0x23,
        top,
        if in_stack { er } else { ksp },
        hw_ss,
    );
    // Irq/0x24: a=frame.ss, b=pid<<32|tid, c=cpu
    crate::diag::emit(
        crate::diag::Domain::Irq,
        0x24,
        frame_ss,
        ((pid as u64) << 32) | tid as u64,
        cpu as u64,
    );
}

pub(super) fn crash_dump(code: crate::err::Code, name: &str, rip: u64, cs: u64, rflags: u64, err: Option<u64>) {
    // 统一中枢：先把这次崩溃记进事件树，再倒出最近 16 条，回答"崩之前
    // 发生过什么"。全部走无锁串口，可在崩溃路径安全调用（§12.17）。
    crate::diag::emit(
        crate::diag::Domain::Irq,
        match err {
            Some(e) => 0x1000 | (e as u16 & 0xFF),
            None => 0x1001,
        },
        rip,
        cs,
        rflags,
    );
    crate::diag::dump_tail(16);
    // 飞行环尾部：配合 `flight::trace_bulk` 可以看出崩溃前最后几笔批量写
    // 落点（是否写进了内核栈帧、长度多少），用来锁定"栈上返回地址被写成
    // 数据"的写入者（0005 §12.45.6）。
    crate::flight::dump_tail_serial(48);
    let (cr2, cr3): (u64, u64);
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) cr2);
        core::arch::asm!("mov {}, cr3", out(reg) cr3);
    }
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let up = crate::time::millis();
    let cpu = crate::percpu::cpu_id();
    let rsp: u64;
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) rsp);
    }

    // 1) Serial first — 最稳，不受 VGA/CR3 状态影响。
    unsafe {
        serial_init();
        serial_str("\r\n*** KERNEL EXCEPTION: ");
        serial_str(name);
        serial_str(" ***\r\n");
        serial_str("  RIP=");
        serial_hex(rip);
        serial_str("  CS=");
        serial_hex(cs);
        serial_str("  RFLAGS=");
        serial_hex(rflags);
        serial_str("\r\n");
        // 装载基址每次引导都不同（loader 用 MaxAddress 分配），绝对地址无法
        // 直接对符号。打印镜像内偏移 = 可直接 `llvm-nm` 查到的 vaddr。
        if let Some(off) = crate::boot_info::kernel_image_offset(rip) {
            serial_str("  RIP-IMAGE=");
            serial_hex(off);
            serial_str("\r\n");
        }
        if let Some(e) = err {
            serial_str("  f.err=");
            serial_hex(e);
            serial_str("\r\n");
        }
        serial_str("  CR2=");
        serial_hex(cr2);
        serial_str("  CR3=");
        serial_hex(cr3);
        serial_str("\r\n");
        serial_str("  PID=");
        serial_dec(pid as u64);
        serial_str("  TID=");
        serial_dec(tid as u64);
        serial_str("\r\n");
        serial_str("  Uptime=");
        serial_dec(up as u64);
        serial_str("  RSP=");
        serial_hex(rsp);
        serial_str("  CPU=");
        serial_dec(cpu as u64);
        serial_str("\r\n");
        // 崩溃时这块栈页在 PMM 里还是"已占用"吗？若是 FREE，说明栈被提前
        // 还给 PMM（随后被堆/页缓存复用），而不是被谁原地写坏。
        {
            if let Some(off) = crate::vmm::win_to_phys(rsp) {
                serial_str("  stack_page_used=");
                serial_dec(crate::pmm::frame_in_use(off) as u64);
                serial_str("\r\n");
            }
        }
        // Stack walk: print first 16 qwords at RSP (possible return addresses).
        // Extended from 8 to 16 to give a usable return-address chain for the
        // intermittent low-RIP (0x800a) faults; RSP is already known valid, so
        // this read cannot itself fault.
        serial_str("  stack:");
        for i in 0..16u64 {
            serial_str(" [");
            serial_hex(i);
            serial_str("]=");
            let val: u64 = unsafe { core::ptr::read_volatile((rsp + i * 8) as *const u64) };
            serial_hex(val);
            // 落在内核镜像里的表项是返回地址，顺手给镜像内偏移。
            if let Some(off) = crate::boot_info::kernel_image_offset(val) {
                serial_str("<+");
                serial_hex(off);
                serial_str(">");
            }
        }
        serial_str("\r\n");
        // 内核栈现场：栈基址/栈顶/已用量 + 栈底哨兵 + 返回地址扫描。
        //
        // 崩溃帧的 RSP 一定落在当前线程的内核栈上。把栈顶算出来就能判定
        // "是栈溢出"还是"栈被原地写坏"；再从 RSP 往上扫到栈顶，把所有
        // 落在内核镜像里的 qword 打出来 —— 一条不依赖 RBP 的调用链
        // （用 boot/test/sym.js 符号化）。
        let (mut sph, mut stop) = (0u64, 0u64);
        crate::process::try_with_table(|procs| {
            let pid = crate::sched::current_pid();
            let tid = crate::sched::current_tid();
            for p in procs.iter() {
                if p.pid == pid {
                    for t in p.threads.iter() {
                        if t.tid == tid {
                            sph = t.kernel_stack_phys;
                            stop = t.kernel_stack_top;
                        }
                    }
                }
            }
        });
        serial_str("  kstack_phys=");
        serial_hex(sph);
        serial_str(" top=");
        serial_hex(stop);
        if stop > rsp {
            serial_str(" used=");
            serial_dec(stop - rsp);
        }
        serial_str("\r\n");
        if sph != 0 {
            let base = crate::vmm::phys_win(sph) as u64;
            let g0 = core::ptr::read_volatile(base as *const u64);
            let g1 = core::ptr::read_volatile((base + 8) as *const u64);
            serial_str("  kstack_guard=");
            serial_str(
                if g0 == crate::pmm::KSTACK_GUARD_MAGIC
                    && g1 == !crate::pmm::KSTACK_GUARD_MAGIC
                {
                    "ok"
                } else {
                    "BROKEN"
                },
            );
            serial_str("\r\n");
        }
        {
            let end = if stop > rsp && stop - rsp <= 0x4_0000 {
                stop
            } else {
                rsp + 0x4000
            };
            // 代码段区间：只保留真正的返回地址（落在 .rodata/.data 的
            // 数据指针一律丢弃 —— 它们会把调用链淹掉）。
            extern "C" {
                static __text_start: u8;
                static __text_end: u8;
            }
            let (ts, te) = unsafe {
                (
                    &raw const __text_start as u64,
                    &raw const __text_end as u64,
                )
            };
            serial_str("  bt:");
            let mut n = 0u32;
            let mut a = rsp;
            while a + 8 <= end && n < 64 {
                let v = core::ptr::read_volatile(a as *const u64);
                if v >= ts && v < te {
                    if let Some(off) = crate::boot_info::kernel_image_offset(v) {
                        serial_str(" ");
                        serial_dec(a - rsp);
                        serial_str(":");
                        serial_hex(off);
                        n += 1;
                    }
                }
                a += 8;
            }
            serial_str("\r\n");
        }
        serial_str("ms\r\n");
    }

    // 3) dmesg ring 同步直写：错误/降级低频时必须实时可见，不依赖 tick 异步 drain。
    crate::err::report(code, "kernel exception (crash dump follows)");
    //    若 serial dump 路径未稳定，本路径保持最小依赖。

    // 2) VGA panel (best-effort; may fail if CR3 is broken).
    //
    // **有界获取**：异常可能恰好发生在"本 CPU 正持有 WRITER 打印"期间，
    // 这时 `get()` 会无限自旋 → 崩溃路径自己把自己锁死，连串口 dump 都
    // 出不来。拿不到就只走串口。
    if let Some(mut w) = crate::vga::WRITER.try_get_bounded() {
        w.set_colour(crate::vga::Colour::LightRed, crate::vga::Colour::Black);
    }
    println!();
    println!("*** KERNEL EXCEPTION: {} ***", name);
    println!(
        "  RIP={:#018x}  CS={:#06x}  RFLAGS={:#010x}",
        rip, cs, rflags
    );
    if let Some(e) = err {
        println!("  f.err={:#010x}", e);
    }
    println!("  CR2={:#018x}  CR3={:#018x}", cr2, cr3);
    println!("  PID={}  TID={}", pid, tid);
    println!("  Uptime: {}ms", up);
    if let Some(mut w) = crate::vga::WRITER.try_get_bounded() {
        w.set_colour(crate::vga::Colour::White, crate::vga::Colour::Black);
    }
}
// -----------------------------------------------------------------------
// Exception handlers
// -----------------------------------------------------------------------
/// CPU 异常的唯一分发表：整条异常路径与 IRQ/syscall 共用 `trap_common`
/// 的 TrapFrame 与出口（deliver_signals → pick_next → iretq）。这样异常
/// 返回用户态时也有**唯一**的出口（KPTI 在这里切回用户 CR3）；此前各
/// `x86-interrupt` 处理器自带 iretq，无法插入 CR3 切换。
///
/// #BP(3)/#DB(1) 不在这里：它们有 dbgwatch/ptrace 专用分支，直接写在
/// `trap_handler` 的 match 里。
pub(super) fn exception(f: &mut TrapFrame) {
    match f.int_no {
        0 => exc_de(f),
        2 => exc_nmi(f),
        4 => exc_of(f),
        5 => exc_br(f),
        6 => exc_ud(f),
        7 => exc_nm(f),
        8 => exc_df(f),
        10 => exc_ts(f),
        11 => exc_np(f),
        12 => exc_ss(f),
        13 => exc_gp(f),
        14 => exc_pf(f),
        _ => {}
    }
}

pub(super) fn exc_de(f: &mut TrapFrame) {
    crash_dump(crate::err::Code::ExcDe, "#DE divide-by-zero", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_nmi(_f: &mut TrapFrame) {
    // panic 已经广播 NMI：所有核都必须停住，不能再打印/调度/改任何状态。
    if crate::apic::panic_stopped() {
        loop {
            unsafe {
                asm!("cli");
                asm!("hlt");
            }
        }
    }
    println!("[NMI] Non-maskable interrupt");
}
pub(super) fn exc_of(f: &mut TrapFrame) {
    crash_dump(crate::err::Code::ExcOf, "#OF overflow", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_br(f: &mut TrapFrame) {
    crash_dump(crate::err::Code::ExcBr, "#BR bound-range exceeded", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_ud(f: &mut TrapFrame) {
    // 同 exc_pf：先判断"是不是已经在执行非法代码"（§12.19）。
    if !crate::idt::code_ptr_valid(f.rip, f.cs) {
        crate::idt::serial_hex_line("[FAULT] ud rip outside code=", f.rip);
        crate::diag::emit(crate::diag::Domain::Irq, 0x0005, f.rip, f.cs, 0);
    }
    // ring-3 #UD：用户态 panic=abort（ud2）落到这里。按 SIGILL 终止该进程
    // 并切换到下一线程——此前整机 crash dump + halt，把用户态 panic 变成了
    // 全系统死亡（sudo-rs 信号处理器 panic 即触发此路径）。
    // 内核态 #UD 仍是真正的内核 bug：crash dump + halt。
    if f.cs & 3 != 0 {
        let pid = crate::sched::current_pid();
        let _ = crate::process::exit(pid, 128 + 4); // SIGILL
        crate::sched::zombie_reschedule_from_exception();
    }
    // 内核态 #UD：崩溃现场必须能上串口。若被中断的代码正持着控制台/串口锁，
    // `crash_dump` 会自旋在锁上（同核重入）——先强制释放，再打印。
    // 现场（0005 §12.79.B）：BSP 停在 #UD 的 hlt 循环，串口却一个字都没有。
    crate::vga::force_release_console_locks();
    crash_dump(crate::err::Code::ExcUd, "#UD invalid opcode", f.rip, f.cs, f.rflags, None);
    loop {
        // 中断门已清 IF；显式 cli 保证不会因为 NMI/其它路径再次进入。
        unsafe { asm!("cli", "hlt") }
    }
}
pub(super) fn exc_nm(f: &mut TrapFrame) {
    // Lazy FPU restore: clear CR0.TS and restore the current thread's
    // saved FPU state so the FPU instruction can be retried.
    //
    // If #NM fires in ring 0 (kernel path), just clear TS and return.
    // Acquiring the process table lock here while already holding it
    // (e.g. inside pick_next) would deadlock. Kernel code that ends up
    // needing the FPU is rare; clearing TS is sufficient.
    if f.cs & 3 == 0 {
        crate::err::warn(
        // 保存/恢复：进入前保存 FPU（TS 位管理），避免 lazy 恢复冲突。
            crate::err::Code::ExcNm,
            "kernel path used FPU with CR0.TS set, lazy-restore cleared TS",
        );
        unsafe { crate::sched::cr0_clts(); }
        return;
    }
    crate::sched::nm_restore_fpu();
}
pub(super) fn exc_df(f: &mut TrapFrame) {
    crash_dump(crate::err::Code::ExcDf, "#DF double fault", f.rip, f.cs, f.rflags, Some(f.err));
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_ts(f: &mut TrapFrame) {
    crash_dump(crate::err::Code::ExcTs, "#TS invalid TSS", f.rip, f.cs, f.rflags, Some(f.err));
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_np(f: &mut TrapFrame) {
    crash_dump(
        crate::err::Code::ExcNp,
        "#NP segment not present",
        f.rip,
        f.cs,
        f.rflags,
        Some(f.err),
    );
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_ss(f: &mut TrapFrame) {
    crash_dump(
        crate::err::Code::ExcSs,
        "#SS stack-segment fault",
        f.rip,
        f.cs,
        f.rflags,
        Some(f.err),
    );
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) fn exc_gp(f: &mut TrapFrame) {
    // 出口帧修复：KPTI 出口把已验证帧复制到入口栈后，副本偶发被写坏，
    // iretq 随即 #GP（现场 err=不存在的选择子 / RIP 非 canonical）。
    // 源帧仍在内核栈上且已校验过：重拷贝 + 重新 iretq，避免整机停机。
    if f.cs == 0x08 && f.rip == crate::idt::kti_iretq_addr() {
        if unsafe { crate::kti::try_repair_iret() } {
            unreachable!("try_repair_iret must not return on success");
        }
    }
    if f.cs & 3 != 0 {
        let pid = crate::sched::current_pid();
        crate::err::warn(
            crate::err::Code::ExcGp,
            "ring-3 GP fault -> SIGSEGV terminate",
        );
        serial_line("[#GP] ring-3 fault -> SIGSEGV terminate");
        serial_hex_line("[#GP] rip=", f.rip);
        serial_hex_line("[#GP] error=", f.err);
        let _ = crate::process::exit(pid, 128 + crate::process::SIGSEGV as i32);
        crate::sched::zombie_reschedule_from_exception();
    }
    crash_dump(
        crate::err::Code::ExcGp,
        "#GP general protection",
        f.rip,
        f.cs,
        f.rflags,
        Some(f.err),
    );
    loop {
        unsafe { asm!("hlt") }
    }
}
// 无 error code 的中断号清单。x86-interrupt ABI 会自动补 error code。
pub(super) fn exc_pf(f: &mut TrapFrame) {
    // 已在执行非法代码？（异常也走 trap_common，出口校验会看到这种帧；
    // 这里仍先留一条更早的现场，0005 §12.19。）
    if !crate::idt::code_ptr_valid(f.rip, f.cs) {
        crate::idt::serial_hex_line("[FAULT] pf rip outside code=", f.rip);
        // 故障帧地址 = CPU 压栈前的 RSP - 24（内核态异常只压 rip/cs/rflags）。
        // fb+24 就是故障函数自己的返回地址 —— crash_dump 的 bt 用这个基准
        // 才能把调用链对上（bt 的 delta 是相对它自己的 RSP）。
        crate::idt::serial_hex_line("[FAULT] pf frame=", f as *const TrapFrame as u64);
        crate::diag::emit(crate::diag::Domain::Irq, 0x0004, f.rip, f.cs, 0);
    }
// 有 error code 的中断号清单。CPU 自动压入 (frame, f.err)。
    // f.err bit 1 = write fault, bit 2 = user-mode fault
    let is_write = f.err & 0x2 != 0;
    let is_user = f.err & 0x4 != 0;
    crate::prof::page_fault();

    let cr2: u64;
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) cr2);
    }
    if is_user {
        crate::kti::probe_pf(cr2);
    }

    // 伪缺页（V11）：另一个核刚刚为本进程安装了/恢复了该页（COW、swap-in、
    // mprotect），本核的 TLB 里仍是旧项。PTE 现在已满足本次访问就直接
    // 冲刷本核并重试，避免重复分配/重复换入或误报 SIGSEGV。
    //
    // **必须排除保留位故障**（f.err bit3=RSVD）：那种 PTE 虽然置了
    // Present/User，但物理帧号里带保留位（例如把 0xFFFF_FFFF_0000_0000
    // 这样的坏 BAR 写进 PTE）。此时 invlpg + 重试只会**无限重复同一条
    // 指令**——现场就是 udrvprobe 在 MMIO 读上原地缺页，进程既不前进也不
    // 被杀。RSVD 必须交给下面的真实解析路径（能修就修，不能修就 SIGSEGV）。
    if is_user && f.err & 0x8 == 0 {
        // KPTI：trap 期间 CR3 是内核 PD，当前进程的 PD 只能从进程表取。
        let pd = crate::process::try_with_table(|procs| {
            procs
                .iter()
                .find(|p| p.pid == crate::sched::current_pid())
                .map(|p| p.page_dir)
        })
        .flatten()
        .unwrap_or(crate::vmm::UserPageDir::invalid());
        let e = crate::vmm::user_page_entries(&pd, cr2)[3];
        // bits 62..52 必须是 0（位 63 是 NX，允许）。
        let reserved_bits = e & 0x7FF0_0000_0000_0000u64 != 0;
        if !reserved_bits && e & crate::vmm::PTE_PRESENT != 0 && e & crate::vmm::PTE_USER != 0 {
            let writable_now = !is_write || e & crate::vmm::PTE_WRITABLE != 0;
            if writable_now {
                unsafe {
                    core::arch::asm!("invlpg [{0}]", in(reg) cr2, options(nostack));
                }
                return;
            }
        }
    }

    // Attempt COW resolution for user-mode write faults.
    if is_write && is_user {
        let pid = crate::sched::current_pid();
        let mut procs = crate::process::table_locked();
        if let Some(proc) = procs.iter().find(|p| p.pid == pid) {
            match crate::vmm::with_user_page_tables(|| {
                crate::vmm::cow_fault(&proc.page_dir, cr2)
            }) {
                crate::vmm::CowResult::Resolved => return, // fault resolved, retry
                crate::vmm::CowResult::Failed => serial_line("[#PF] COW unresolved"),
                crate::vmm::CowResult::NotCow => {}
            }
        }
    }

    if is_user {
    // demand paging 缺页路径；先查页表与 PTE_SWAPPED 标记。
        let pid = crate::sched::current_pid();
        let mut procs = crate::process::table_locked();

        let swapped = procs
        // (1) 检查 PTE_SWAPPED 标记。
            .iter()
            .find(|p| p.pid == pid)
            .map(|proc| {
                let pd = proc.page_dir;
                let exec = proc
                    .vmas
                    .iter()
                    .find(|v| v.contains(cr2))
                    .map(|v| v.prot & crate::vmm::VMA_EXEC != 0)
                    .unwrap_or(false);
                let pte = unsafe {
                    crate::vmm::leaf_pte_ptr(pd.phys, cr2).map(|p| *p)
                };
                (pd, pte, exec)
            });
        if let Some((pd, Some(e), exec)) = swapped {
            if e & crate::vmm::PTE_SWAPPED != 0 {
                let (writable, exec2) = match procs.iter().find(|p| p.pid == pid) {
                    Some(p) => match crate::vmm::vma_find(&p.vmas, cr2) {
                        Some(v) => (v.writable(), v.prot & crate::vmm::VMA_EXEC != 0),
                        None => (false, false),
                    },
                    None => (false, false),
                };
                let exec = exec || exec2;
                if crate::vmm::swap_in(&pd, cr2, e, writable, exec) {
                    return; // page restored, retry the instruction
                }
                crate::idt::serial_line("[#PF] swap-in failed, evict+retry");
                // swap_out_pass 的压缩段刻意不持进程表写门：先放门让压缩在
                // 无锁的情况下跑完，再重新取门做重试判断。
                drop(procs);
                let evicted = crate::vmm::swap_out_pass();
                procs = crate::process::table_locked();
                if evicted > 0 {
                    // 解 COW 或懒分配后重试。
                    let e2 = unsafe {
                        crate::vmm::leaf_pte_ptr(pd.phys, cr2).map(|p| *p)
                    };
                    if let Some(e) = e2 {
                        if e & crate::vmm::PTE_SWAPPED != 0 {
                            let (writable2, exec3) = match procs.iter().find(|p| p.pid == pid) {
                                Some(p) => match crate::vmm::vma_find(&p.vmas, cr2) {
                                    Some(v) => (v.writable(), v.prot & crate::vmm::VMA_EXEC != 0),
                                    None => (false, false),
                                },
                                None => (false, false),
                            };
                            if crate::vmm::swap_in(&pd, cr2, e, writable2, exec3) {
                                return;
                            }
                        }
                    }
                }
            }
        }

        // 文件映射缺页（V7）：先在进程表锁内快照 pd/VMA，释放锁后再做
        // 磁盘 IO —— 持 PROCS 取 REDOX 会与写回路径形成锁序死锁。
        let file_vma = procs.iter().find(|p| p.pid == pid).and_then(|p| {
            crate::vmm::vma_find(&p.vmas, cr2)
                .filter(|v| v.file.node != 0)
                .map(|v| (p.page_dir, *v))
        });
        if let Some((pd, vma)) = file_vma {
            drop(procs);
            let one = [vma];
            if crate::vmm::with_user_page_tables(|| {
                crate::vmm::lazy_alloc_user_page(&pd, &one, cr2, is_write)
            }) {
                return;
            }
            procs = crate::process::table_locked();
        }

        // Only demand-paging / swap-retry can fix a fault on an address that
        // has a VMA.  If the address has no VMA at all (wild pointer, or a
        // deliberate ring-3 touch of kernel/low memory as in isotest), swapping
        // pages out cannot help -- skip it and go straight to SIGSEGV.
        let has_vma = procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|proc| {
                crate::vmm::vma_find(&proc.vmas, cr2)
                    .map_or(false, |v| v.file.node == 0)
            })
            .unwrap_or(false);
        if has_vma {
            let ok = procs
                .iter()
                .find(|p| p.pid == pid)
                .map(|proc| {
                    crate::vmm::with_user_page_tables(|| {
                        crate::vmm::lazy_alloc_user_page(
                            &proc.page_dir,
                            &proc.vmas,
                            cr2,
                            is_write,
                        )
                    })
                })
                .unwrap_or(false);
            if ok {
                return; // frame installed, retry the instruction
            }

            // 压缩/换出在进程表写门外执行（三段式 swap_out_pass）。
            drop(procs);
            let evicted = crate::vmm::swap_out_pass();
            procs = crate::process::table_locked();
            if evicted > 0 {
                let ok2 = procs
                    .iter()
                    .find(|p| p.pid == pid)
                    .map(|proc| {
                        crate::vmm::with_user_page_tables(|| {
                            crate::vmm::lazy_alloc_user_page(
                                &proc.page_dir,
                                &proc.vmas,
                                cr2,
                                is_write,
                            )
                        })
                    })
                    .unwrap_or(false);
                if ok2 {
                    return;
                }
            }
        }
    }

    // Unresolvable USER-mode fault (e.g. ring-3 touching kernel memory, or a
    // wild pointer): this is a per-process error, NOT a kernel bug.  POSIX
    // default action for SIGSEGV is to terminate the offending process — do
    // that instead of halting the whole kernel, so a buggy/hostile user task
    // cannot take the system down.  The kernel stays alive; the scheduler
    // picks another runnable thread at the next timer tick.
    if is_user {
        let pid = crate::sched::current_pid();
        crate::err::warn(
            crate::err::Code::ExcPf,
            "ring-3 unresolvable fault -> SIGSEGV terminate",
        );
        serial_line("[#PF] ring-3 fault");
        let active_cr3: u64;
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) active_cr3);
        }
        let pd = crate::process::table_locked()
            .iter()
            .find(|proc| proc.pid == pid)
            .map(|proc| proc.page_dir)
            .unwrap_or(crate::vmm::UserPageDir::invalid());
        serial_hex_line("[#PF] cr2=", cr2);
        serial_hex_line("[#PF] rip=", f.rip);
        serial_hex_line("[#PF] error=", f.err);
        serial_hex_line("[#PF] active cr3=", active_cr3);
        serial_hex_line("[#PF] process pd=", pd.phys as u64);
        let entries = crate::vmm::user_page_entries(&pd, cr2);
        serial_hex_line("[#PF] pml4e=", entries[0]);
        serial_hex_line("[#PF] pdpte=", entries[1]);
        serial_hex_line("[#PF] pde=", entries[2]);
        serial_hex_line("[#PF] pte=", entries[3]);
        // Neighborhood of cr2 plus the RIP page PTE (use-after-munmap vs
        // never-tracked shared/interp frame).
        {
            let cr2_page = cr2 & !0xfffu64;
            for d in -4i64..=4 {
                let a = (cr2_page as i64 + d * 4096) as u64;
                let e = crate::vmm::user_page_entries(&pd, a);
                let mut s = alloc::format!("[#PF]  near {:016x} pte={:016x}", a, e[3]);
                if a == cr2_page {
                    s.push_str(" <==CR2");
                }
                crate::idt::serial_line(&s);
            }
            let rip_page = f.rip & !0xfffu64;
            let re = crate::vmm::user_page_entries(&pd, rip_page);
            let rs = alloc::format!("[#PF]  rip page={:016x} pte={:016x}", rip_page, re[3]);
            crate::idt::serial_line(&rs);
            // 取证(2026-10-10 第二版):崩溃时刻 rip 页物理内容。不走 translate()
            // ——上一版两次相邻 walk 之间页表被活体改写(用户虚指 0x7180fe2d6000
            // 被当物理帧),translate 的 phys_win 写带保留位 PTE → RSVD #PF → 在
            // handler 内二次崩溃。这里直接用 walk-1 已读到的 pte 取物理帧,
            // 并对帧值做 <4GB 防护(超界即打印原样跳过,绝不 phys_win)。
            if re[3] & 1 != 0 {
                let rphys = re[3] & 0x000f_ffff_ffff_f000u64;
                serial_hex_line("[#PF]  ripmem frame=", rphys);
                serial_hex_line("[#PF]  ripmem refs=", crate::pmm::get_refcount(rphys) as u64);
                if rphys < 0x1_0000_0000u64 {
                    // 页内偏移。曾误写 `f.rip & !0xf`(保留高位)→ phys_win 把
                    // 用户虚址当物理地址 → RSVD #PF 在 handler 内二次崩溃。
                    let row0 = f.rip & 0xfffu64;
                    for row in 0..4u64 {
                        let bytes = unsafe { crate::vmm::under_kern_pd(|| {
                            let base = crate::vmm::phys_win(rphys + row0 + row * 16) as *const u8;
                            let mut b = [0u8; 16];
                            for k in 0..16 {
                                b[k] = *base.add(k)
                            }
                            b
                        }) };
                        let mut s = alloc::format!("[#PF]  ripmem {:016x}  ", rip_page + row0 + row * 16);
                        for k in 0..16 {
                            s.push_str(&alloc::format!("{:02x} ", bytes[k]));
                        }
                        s.push(' ');
                        for k in 0..16 {
                            let c = bytes[k];
                            s.push(if (32..127).contains(&c) { c as char } else { '.' });
                        }
                        crate::idt::serial_line(&s);
                    }
                } else {
                    crate::idt::serial_line("[#PF]  ripmem SKIPPED (frame >= 4GB)");
                }
            }
        }
        // 取证(2026-10-10 第二版):用户栈回溯。崩溃点 0x2160a 是文件指令
        // 中间 → 控制流如何进入 outline_impl 只能靠栈上的返回地址链回答。
        // 只读用户栈（不做帧下探：异常帧的 GPR 由 trap_common 统一保存）。
        // 栈页可能不可映射——逐项防护。
        {
            serial_hex_line("[#PF] rsp=", f.rsp);
            serial_hex_line("[#PF] rflags=", f.rflags);
            // 用户态 TLS 取证（0005 §12.71）：`mov [fs:0x…], …` 型 fault 的
            // 根因只有两种——架构 FS_BASE 被写坏，或内核记账（user_fs_base）
            // 与实际 MSR 不一致。两者都打出来即可一次分辨。
            unsafe {
                serial_hex_line(
                    "[#PF] fs_base=",
                    crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE),
                );
            }
            {
                let pid = crate::sched::current_pid();
                let tid = crate::sched::current_tid();
                let tls = crate::process::try_with_table(|procs| {
                    procs
                        .iter()
                        .find(|p| p.pid == pid)
                        .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                        .map(|t| t.user_fs_base)
                        .unwrap_or(0)
                })
                .unwrap_or(0);
                serial_hex_line("[#PF] tls_book=", tls);
            }
            let sp_page = f.rsp & !0xfffu64;
            let se = crate::vmm::user_page_entries(&pd, sp_page);
            if se[3] & 1 != 0 && (se[3] & 0x000f_ffff_ffff_f000u64) < 0x1_0000_0000u64 {
                let sphys = (se[3] & 0x000f_ffff_ffff_f000u64) | (f.rsp & 0xfffu64);
                // 不跨页:栈指针贴近页尾时截断,避免 phys_win 越界页。
                let nslots = (((0x1000u64 - (f.rsp & 0xfffu64)) / 8) as usize).min(16);
                for i in 0..nslots {
                    let v = unsafe { crate::vmm::under_kern_pd(|| {
                        let p = crate::vmm::phys_win(sphys + (i as u64) * 8) as *const u64;
                        *p
                    }) };
                    let hint = if (0x7180_0000_0000u64..0x7190_0000_0000u64).contains(&v) {
                        " <== user code ptr"
                    } else {
                        ""
                    };
                    crate::idt::serial_line(&alloc::format!("[#PF]  stack[{:2}] {:016x}{}", i, v, hint));
                }
            } else {
                crate::idt::serial_line("[#PF]  stack unreadable");
            }
        }
        // 取证(2026-10-10 第二版):故障进程全页表树扫描,三类异常一次现形:
        //   GARBAGE      —— present 表项的帧值 ≥4GB(用户虚指被当物理帧,活体腐败)
        //   UNACCOUNTED  —— USER 叶 PTE 已映射但 PMM refs==0(映射没记账;下一次
        //                   任何路径 dec/free 即偷帧 → 文本页/页表页被回收复用)
        //   DUP          —— 同一物理帧被两个以上 USER 叶 PTE 引用(帧双重映射)
        // 表级帧全程 <4GB 防护:垃圾表即打印并弃该子树,绝不让 phys_win 碰保留位。
        {
            const AM: u64 = 0x000f_ffff_ffff_f000u64;
            const LIM: u64 = 0x1_0000_0000u64;
            crate::idt::serial_line("[#PF] tree scan begin");
            let p4 = pd.phys as u64;
            let mut user_leaves = 0u64;
            let mut cow = 0u64;
            let mut shm = 0u64;
            let mut kshared = 0u64;
            let mut ledger: alloc::vec::Vec<(u64, u64)> = alloc::vec::Vec::new(); // (frame, va)
            // 内核栈物理区间：用户页表里若出现指向它们的 PTE，用户写就会改到
            // 内核栈（trap 帧就在栈上）。DR 写断点按线性地址匹配，抓不到别名。
            let mut kstk_ranges = [(0u64, 0u64); 8];
            {
                let mut n = 0usize;
                let pages = (crate::process::KSTACK_FRAMES * crate::pmm::PAGE_SIZE) as u64;
                let _ = crate::process::try_with_table(|procs| {
                    for p in procs.iter() {
                        for t in p.threads.iter() {
                            if t.kernel_stack_phys != 0 && n < 8 {
                                kstk_ranges[n] =
                                    (t.kernel_stack_phys, t.kernel_stack_phys + pages);
                                n += 1;
                            }
                        }
                    }
                });
            }
            // 表页本身是否落在某个内核栈区间里？若是，说明这个页同时被当
            // 页表页和栈用（页表页被提前释放后又被分配成栈，写 PTE 就会
            // 直接改栈内容——坏帧里出现 PTE 形态的值正是这个指纹）。
            let in_kstack = |phys: u64| -> bool {
                kstk_ranges
                    .iter()
                    .any(|(lo, hi)| *hi != 0 && phys >= *lo && phys < *hi)
            };
            let p4_ok = p4 < LIM;
            if p4_ok {
                unsafe {
                    crate::vmm::under_kern_pd(|| {
                        // 表页引用协议(pmm::FrameKind::Table):活表页 refs 恒 1。
                        // refs≠1 的表页 = 被错 free/被偷/被复用的活体指纹。
                        let r0 = crate::pmm::get_refcount(p4);
                        if r0 != 1 {
                            crate::idt::serial_line(&alloc::format!("[#PF]  TBLREFS pml4 table={:x} refs={} (expect 1)", p4, r0));
                        }
                        let t4 = crate::vmm::phys_win(p4) as *const u64;
                        for i4 in 0..512u64 {
                            let e4 = *t4.add(i4 as usize) & AM;
                            if e4 == 0 || e4 >= LIM { continue; }
                            // 内核半区 PML4[256..512) 混有启动静态表(refs==0 合法)
                            // 与 premap 分配表(refs==1),不检;用户半区必查。
                            if i4 < 256 {
                                let r4 = crate::pmm::get_refcount(e4);
                                if r4 != 1 {
                                    crate::idt::serial_line(&alloc::format!("[#PF]  TBLREFS lvl4[{}] table={:x} refs={} (expect 1)", i4, e4, r4));
                                }
                            }
                            let t3 = crate::vmm::phys_win(e4) as *const u64;
                            for i3 in 0..512u64 {
                                let e3 = *t3.add(i3 as usize);
                                if e3 & 1 == 0 { continue; }
                                let f3 = e3 & AM;
                                if e3 & 0x80 != 0 {
                                    continue; // HUGE(内核 identity)
                                }
                                if f3 == 0 || f3 >= LIM {
                                    crate::idt::serial_line(&alloc::format!("[#PF]  GARBAGE lvl3 va={:016x} entry={:016x} table={:016x}", (i4 << 39) | (i3 << 30), e3, e4));
                                    continue;
                                }
                                // 只查 USER 且非 KSHARED 的自有表页(静态嫁接表 refs==0 合法)。
                                if e3 & 4 != 0 && e3 & 0x400 == 0 {
                                    let r3 = crate::pmm::get_refcount(f3);
                                    if r3 != 1 {
                                        crate::idt::serial_line(&alloc::format!("[#PF]  TBLREFS lvl3 va={:016x} table={:x} refs={} (expect 1)", (i4 << 39) | (i3 << 30), f3, r3));
                                    }
                                }
                                if in_kstack(f3) {
                                    crate::idt::serial_line(&alloc::format!(
                                        "[#PF]  KSTACK-TBL lvl3 table={:x}",
                                        f3
                                    ));
                                }
                                let t2 = crate::vmm::phys_win(f3) as *const u64;
                                for i2 in 0..512u64 {
                                    let e2 = *t2.add(i2 as usize);
                                    if e2 & 1 == 0 { continue; }
                                    let f2 = e2 & AM;
                                    if e2 & 0x80 != 0 {
                                        if e2 & 0x800 != 0 {
                                            shm += 1;
                                        }
                                        // 取证:USER huge-SHM 叶(窗口/控制台缓冲)。
                                        // clone_subtree 对 huge 叶逐字复制不 inc
                                        // → 子进程 teardown dec 会偷引用 → 区域
                                        // 销毁 dec 借用引用后 refs==0 静默 free。
                                        // 抽查头/中/尾构成帧 refcount,0=已被盗。
                                        if e2 & 4 != 0 && e2 & 0x800 != 0 && e2 & 0x400 == 0 {
                                            let base = e2 & AM;
                                            if base != 0 && base + 0x1ff * 0x1000 < LIM {
                                                let r0 = crate::pmm::get_refcount(base);
                                                let rm = crate::pmm::get_refcount(base + 0x100 * 0x1000);
                                                let rl = crate::pmm::get_refcount(base + 0x1ff * 0x1000);
                                                crate::idt::serial_line(&alloc::format!(
                                                    "[#PF]  HUGESHM va={:016x} pde={:016x} refs[0/mid/last]={}/{}/{}",
                                                    (i4 << 39) | (i3 << 30) | (i2 << 21), e2, r0, rm, rl
                                                ));
                                            }
                                        }
                                        continue;
                                    }
                                    if f2 == 0 || f2 >= LIM {
                                        crate::idt::serial_line(&alloc::format!("[#PF]  GARBAGE lvl2 va={:016x} entry={:016x} table={:016x}", (i4 << 39) | (i3 << 30) | (i2 << 21), e2, f3));
                                        continue;
                                    }
                                    if e2 & 4 != 0 && e2 & 0x400 == 0 {
                                        let r2 = crate::pmm::get_refcount(f2);
                                        if r2 != 1 {
                                            crate::idt::serial_line(&alloc::format!("[#PF]  TBLREFS lvl2 va={:016x} table={:x} refs={} (expect 1)", (i4 << 39) | (i3 << 30) | (i2 << 21), f2, r2));
                                        }
                                    }
                                    if in_kstack(f2) {
                                        crate::idt::serial_line(&alloc::format!(
                                            "[#PF]  KSTACK-TBL lvl2 table={:x}",
                                            f2
                                        ));
                                    }
                                    let t1 = crate::vmm::phys_win(f2) as *const u64;
                                    for i1 in 0..512u64 {
                                        let e1 = *t1.add(i1 as usize);
                                        if e1 & 1 == 0 || e1 & 4 == 0 { continue; }
                                        let va = (i4 << 39) | (i3 << 30) | (i2 << 21) | (i1 << 12);
                                        let fr = e1 & AM;
                                        if e1 & 0x200 != 0 { cow += 1; }
                                        if e1 & 0x800 != 0 { shm += 1; }
                                        if e1 & 0x400 != 0 { kshared += 1; }
                                        if fr >= LIM {
                                            crate::idt::serial_line(&alloc::format!("[#PF]  GARBAGE leaf va={:016x} pte={:016x} table={:016x}", va, e1, f2));
                                            continue;
                                        }
                                        user_leaves += 1;
                                        // 内核栈别名检查
                                        for (lo, hi) in kstk_ranges.iter() {
                                            if *hi != 0 && fr >= *lo && fr < *hi {
                                                crate::idt::serial_line(&alloc::format!(
                                                    "[#PF]  KSTACK-ALIAS va={:016x} pte={:016x}",
                                                    va, e1
                                                ));
                                            }
                                        }
                                        if let Some((_, first_va)) = ledger.iter().find(|(f0, _)| *f0 == fr) {
                                            crate::idt::serial_line(&alloc::format!("[#PF]  DUP frame={:x} va1={:016x} va2={:016x}", fr, first_va, va));
                                        } else {
                                            ledger.push((fr, va));
                                        }
                                        if crate::pmm::get_refcount(fr) == 0 {
                                            crate::idt::serial_line(&alloc::format!("[#PF]  UNACCOUNTED va={:016x} frame={:x} pte={:016x}", va, fr, e1));
                                        }
                                    }
                                }
                            }
                        }
                    });
                }
            }
            crate::idt::serial_line(&alloc::format!("[#PF] tree scan end: user_leaves={} cow={} shm={} kshared={} distinct={}", user_leaves, cow, shm, kshared, ledger.len()));
            if !p4_ok {
                serial_hex_line("[#PF]  tree scan skipped, pd phys out of range: ", p4);
            }
        }
        // Dump the nearest present page after cr2: the faulting slice backs
        // onto a libsystem mmap block (header + payload), so its bytes reveal
        // the path string and the actual block layout.
        {
            let cr2p = cr2 & !0xfffu64;
            let mut done = false;
            for d in 1i64..=4 {
                if done { break; }
                let va = (cr2p as i64 + d * 4096) as u64;
                let ee = crate::vmm::user_page_entries(&pd, va);
                if ee[3] & 1 == 0 { continue; }
                done = true;
                // 直接用 walk 已读的 pte,不走 translate(垃圾帧防护,同 ripmem)。
                let phys = ee[3] & 0x000f_ffff_ffff_f000u64;
                if phys < 0x1_0000_0000u64 {
                    for row in 0..10u64 {
                        let bytes = unsafe { crate::vmm::under_kern_pd(|| {
                            let base = crate::vmm::phys_win(phys + row * 16) as *const u8;
                            let mut b = [0u8; 16];
                            for k in 0..16 {
                                b[k] = *base.add(k)
                            }
                            b
                        }) };
                        let mut s = alloc::format!("[#PF]  mem {:016x}  ", va + row * 16);
                        for k in 0..16 {
                            s.push_str(&alloc::format!("{:02x} ", bytes[k]));
                        }
                        s.push(' ');
                        for k in 0..16 {
                            let c = bytes[k];
                            s.push(if (32..127).contains(&c) { c as char } else { '.' });
                        }
                        crate::idt::serial_line(&s);
                    }
                }
            }
        }

        // Diagnostic: dump the faulting process VMA layout so we can see which
        // mapping owns the faulting RIP and where cr2 sits relative to the
        // nearest VMA (use-after-munmap / allocator mismatch). Serial only.
        {
            let procs = crate::process::table_locked();
            if let Some(proc) = procs.iter().find(|p| p.pid == pid) {
                serial_hex_line("[#PF] pid=", pid as u64);
                // 取证(2026-10-10):故障进程身份(name/exe)——vma 列表无 exe
                // 映射反常,须先确认崩溃者是谁(tty/sh/cjkout#2/exec 中间态)。
                {
                    let n = proc.name_len as usize;
                    let m = n.min(proc.name.len());
                    let nm = core::str::from_utf8(&proc.name[..m]).unwrap_or("?");
                    crate::idt::serial_line(&alloc::format!("[#PF] name={}", nm));
                    crate::idt::serial_line(&alloc::format!("[#PF] exe={}", proc.exe));
                }
                serial_hex_line("[#PF] vma count=", proc.vmas.len() as u64);
                unsafe {
                    serial_init();
                    for v in proc.vmas.iter() {
                        serial_str("[#PF]  vma ");
                        serial_hex(v.base);
                        serial_str("-");
                        serial_hex(v.end);
                        serial_str(" prot=");
                        serial_hex(v.prot as u64);
                        serial_str(" kind=");
                        serial_byte(if v.kind == crate::vmm::VmaKind::Stack { b'S' } else { b'M' });
                        if v.shared {
                            if v.shm != 0 {
                                serial_str(" shm=");
                                serial_hex(v.shm);
                            } else {
                                serial_str(" fsh");
                            }
                        }
                        if v.contains(cr2) {
                            serial_str(" <==CR2");
                        }
                        if v.contains(f.rip) {
                            serial_str(" <==RIP");
                        }
                        serial_str("\r\n");
                    }
                }
            }
        }
        // NOTE: don't use println! here 鈥?it writes to VGA console which may
        // not be mapped when running under virtio-gpu.  Use serial only.
        crate::syscall::sys_mm::map_log_dump(pid as u64);
        serial_line("[#PF] ring-3 fault -> SIGSEGV terminate");
        // Mark the process a zombie (exit code 128+SIGSEGV) and wake its parent.
        let _ = crate::process::exit(pid, 128 + crate::process::SIGSEGV as i32);
        {
            let mut procs = crate::process::table_locked();
            let ppid = procs
                .iter()
                .find(|p| p.pid == pid)
                .map(|p| p.ppid)
                .unwrap_or(0);
            let mut targets = alloc::vec::Vec::new();
            if let Some(parent) = procs.iter_mut().find(|p| p.pid == ppid && p.is_alive()) {
                for t in parent.threads.iter_mut() {
                    if t.state == crate::process::ThreadState::Blocked {
                        targets.push((parent.pid, t.tid));
                    }
                }
                if parent.state == crate::process::ProcState::Sleeping {
                    parent.state = crate::process::ProcState::Running;
                }
            }
            drop(procs);
            for (wpid, wtid) in targets {
                crate::sched::wake_thread(wpid, wtid);
            }
        }
        // Directly switch to the next runnable thread from this x86-interrupt
        // handler.  We cannot use the normal trap_common/pick_next path because
        // x86-interrupt bypasses trap_common.  zombie_reschedule_from_exception
        // restores the next thread's saved trap_common frame and iretq's into it.
        crate::sched::zombie_reschedule_from_exception();
    }

    // Kernel-mode unresolvable fault.
    //
    // **策略**：若这是"用户进程的 syscall 里"炸的（pid>1 且进程活着），按
    // POSIX 语义终止该进程并继续调度，而不是 halt 整机。
    //
    // 现场就是被这条坑的：`volumes`/管道负载下出现
    //     #PF error=0x8(RSVD), RIP=0x10006, CS=垃圾  (栈被破坏的坏帧)
    // 于是进内核态分支 → crash_dump + hlt → **整个控制台永久静音**，
    // 测试表现为 300~750s 超时。一条命令的内核态错误不该带走整机。
    //
    // 只有故障发生在内核自身上下文（pid 0/1，或定位不到进程）时才 halt。
    let cur_pid = crate::sched::current_pid();
    let killable = cur_pid > 1
        && crate::process::try_with_table(|procs| {
            procs.iter().any(|p| p.pid == cur_pid && p.is_alive())
        })
        .unwrap_or(false);
    // 但"杀掉进程"这条路自己要拿进程表锁：如果故障发生时**本核已经握着
    // PROCS**，走下去就是自死锁（现场会表现为"两个核都停在 PROCS::lock"，
    // 正是 0005 §12.11.8 抓到过的那种形态）。这种情况必须直接停机并 dump，
    // 而不是假装还能继续。
    if killable && crate::process::procs_held_here() {
        serial_line("[#PF] FATAL: kernel fault while holding PROCS -> halt");
        serial_hex_line("[#PF] pid=", cur_pid as u64);
        serial_hex_line("[#PF] cr2=", cr2);
        serial_hex_line("[#PF] err=", f.err);
        serial_hex_line("[#PF] rip=", f.rip);
        crash_dump(
            crate::err::Code::ExcPf,
            "page fault while holding PROCS",
            f.rip,
            f.cs,
            f.rflags,
            Some(f.err),
        );
        loop {
            unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) }
        }
    }
    if killable {
        crate::err::warn(
            crate::err::Code::ExcPf,
            "kernel-mode fault in user syscall -> SIGSEGV process (kernel stays alive)",
        );
        // 被杀线程可能正持控制台锁：先释放，避免同核重入自旋到死。
        crate::vga::force_release_console_locks();
        serial_line("[#PF] kernel-mode fault in user syscall -> kill process");
        serial_hex_line("[#PF] pid=", cur_pid as u64);
        serial_hex_line("[#PF] cr2=", cr2);
        serial_hex_line("[#PF] err=", f.err);
        serial_hex_line("[#PF] rip=", f.rip);
        serial_hex_line("[#PF] cs=", f.cs);
        let _ = crate::process::exit(cur_pid, 128 + crate::process::SIGSEGV as i32);
        {
            let mut procs = crate::process::table_locked();
            let ppid = procs
                .iter()
                .find(|p| p.pid == cur_pid)
                .map(|p| p.ppid)
                .unwrap_or(0);
            let mut targets = alloc::vec::Vec::new();
            if let Some(parent) = procs.iter_mut().find(|p| p.pid == ppid && p.is_alive()) {
                for t in parent.threads.iter_mut() {
                    if t.state == crate::process::ThreadState::Blocked {
                        targets.push((parent.pid, t.tid));
                    }
                }
                if parent.state == crate::process::ProcState::Sleeping {
                    parent.state = crate::process::ProcState::Running;
                }
            }
            drop(procs);
            for (wpid, wtid) in targets {
                crate::sched::wake_thread(wpid, wtid);
            }
        }
        crate::sched::zombie_reschedule_from_exception();
    }

    crash_dump(crate::err::Code::ExcPf, "#PF page fault", f.rip, f.cs, f.rflags, Some(f.err));
    loop {
        unsafe { asm!("hlt") }
    }
}

// -----------------------------------------------------------------------