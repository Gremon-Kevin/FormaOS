// kernel/src/arch/fpu.rs — XSAVE/XCR0 启用与 CPU 特征探测
//
// 目标:把 FPU 状态保存从 FXSAVE(512B,仅 x87+SSE)升级到 XSAVE(按 XCR0
// 掩码覆盖 AVX/AVX-512 等),AI 负载(全用 AVX)的 YMM/ZMM 才能跨上下文切换
// 完整保存。惰性保存机制(CR0.TS + #NM,见 sched.rs)不变。
//
// 设计:
//   - XCR0 掩码 BSP 首次调用 init_fpu_xsave 时用 CPUID 探测计算并存 static;
//     AP 复用同一掩码(同型号 CPU,掩码必然一致),只做各自的 per-CPU 应用
//     (CR4.OSXSAVE 与 XCR0 都是每核寄存器,每核必须各自设置)。
//   - 保存区固定 [u8; 4096] 64 字节对齐(process_types::FpuState);只启用
//     探测出的、区域总大小 ≤ 4096 的位(AMX 等超大组件不启用)。
//   - CPU 不支持 XSAVE 时回退旧 FXSAVE 路径(sched 侧按 xsave_enabled() 分支),
//     内核仍可在任何 CPU(如老 QEMU cpu 模型)上启动。
//
// 不变式:XCR0 bit2(AVX)启用时 bit0(x87)/bit1(SSE)必须已启用;写入
// XCR0 前必须先置 CR4.OSXSAVE,否则 XSETBV #GP。

use core::arch::x86_64::__cpuid_count;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// XSAVE 保存区上限(process_types::FpuState 字节数)。
/// 取 1024:覆盖 XCR0=x87|SSE|AVX 的 832B 区域;AVX-512(2688B)与 AMX
/// 超限自动不启用。不宜再大——Thread 内嵌缓冲,过大显著抬高 fork 的
/// 内核堆水位(forktest B/C 的 MemFree 回收阈值,存量 4KiB/fork 泄漏
/// 待修后再评估放大 AVX-512)。
pub const FPU_STATE_MAX: usize = 1024;

static XSAVE_ENABLED: AtomicBool = AtomicBool::new(false);
static MASK_COMPUTED: AtomicBool = AtomicBool::new(false);
/// XSAVE/XRSTOR 的 EDX:EAX 请求掩码(XCR0 位图子集)。
static XSAVE_MASK: AtomicU64 = AtomicU64::new(0);
/// 启用掩码所需的 XSAVE 区域总大小(CPUID.0DH:0H.EBX,应用掩码后读回)。
static XSAVE_AREA_SIZE: AtomicU32 = AtomicU32::new(0);

/// 本 CPU 是否走 XSAVE 路径(BSP init 后恒定;false 时 sched 回退 FXSAVE)。
#[inline]
pub fn xsave_enabled() -> bool {
    XSAVE_ENABLED.load(Ordering::Relaxed)
}

/// XSAVE/XRSTOR 掩码(xsave_enabled()==false 时无意义)。
#[inline]
pub fn xsave_mask() -> u64 {
    XSAVE_MASK.load(Ordering::Relaxed)
}

/// 启用掩码所需的区域大小(诊断/procfs 用)。
#[inline]
pub fn xsave_area_size() -> u32 {
    XSAVE_AREA_SIZE.load(Ordering::Relaxed)
}

#[inline]
fn read_cr4() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mov {}, cr4", out(reg) v, options(nostack, nomem, preserves_flags)) };
    v
}

/// 读取 XCR0（XRSTOR 映像校验用）。
#[inline]
pub fn read_xcr0() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        core::arch::asm!(
            "xgetbv",
            in("ecx") 0u32,
            out("eax") lo,
            out("edx") hi,
            options(nostack, nomem, preserves_flags),
        );
    }
    ((hi as u64) << 32) | lo as u64
}

/// 本核是否已置 CR4.OSXSAVE（XSAVE/XRSTOR/XGETBV 的前置条件）。
#[inline]
pub fn osxsave_on() -> bool {
    read_cr4() & (1 << 18) != 0
}

/// 本核是否可用 AVX（XCR0 bit2）。用于选择清空 YMM 的方式。
#[inline]
pub fn avx_enabled() -> bool {
    xsave_enabled() && osxsave_on() && (xsave_mask() & (1 << 2)) != 0
}

#[inline]
fn write_cr4(v: u64) {
    unsafe { core::arch::asm!("mov cr4, {0}", in(reg) v, options(nostack, nomem, preserves_flags)) };
}

/// XSETBV:写 XCR0(EDX:EAX = 掩码)。调用前 CR4.OSXSAVE 必须已置位。
#[inline]
unsafe fn xsetbv(mask: u64) {
    core::arch::asm!(
        "xsetbv",
        in("ecx") 0u32, // XCR0
        in("eax") mask as u32,
        in("edx") (mask >> 32) as u32,
        options(nostack, preserves_flags),
    );
}

/// 探测并计算 XCR0 掩码(仅 BSP 首次调用执行)。
///
/// 掩码策略:X87|SSE|AVX(0b111)必进(CPU 支持 XSAVE 且有 AVX 时);
/// AVX-512 三组件(OPMASK/ZMM_Hi256/Hi16_ZMM,bit5-7,三者成套)仅在
/// CPUID.07H.EBX[16] AVX512F 且各 0DH 子叶报支持、总大小 ≤ FPU_STATE_MAX
/// 时追加。QEMU TCG < 10 无 AVX-512 时自动降级到 AVX2,无需特判。
fn compute_mask() -> (u64, u32) {
    // XSAVE/AVX/OSXSAVE:CPUID.01H:ECX[26][28][27]。
    let l1 = __cpuid_count(1, 0);
    let has_xsave = l1.ecx & (1 << 26) != 0;
    let has_avx = l1.ecx & (1 << 28) != 0;
    if !has_xsave {

        return (0, 0); // 回退 FXSAVE 路径
    }
    // 0DH:0H.EAX = XCR0 支持位图;EBX = 应用掩码后的区域大小。
    let d0 = __cpuid_count(0xD, 0);
    let supported = d0.eax as u64;
    // x87+SSSE 基线;AVX 只有在支持位图含 bit2 且 CPU 报 AVX 时启用。
    let mut mask: u64 = 0b11;
    if has_avx && supported & (1 << 2) != 0 {
        mask |= 1 << 2;
    }
    // AVX-512:三个状态组件必须成套启用。
    let avx512_bits = (1 << 5) | (1 << 6) | (1 << 7);
    if mask & (1 << 2) != 0
        && __cpuid_count(7, 0).ebx & (1 << 16) != 0 // AVX512F
        && supported & avx512_bits == avx512_bits
    {
        // 各启用组件的 (offset+size) 总占用必须落在保存区内。
        // Hi16_ZMM(0DH:7H)是最大组件,占满即代表成套位放得下。
        let d7 = __cpuid_count(0xD, 7);
        let hi16_end = d7.ebx as u64 + d7.eax as u64; // offset + size
        if hi16_end <= FPU_STATE_MAX as u64 {
            mask |= avx512_bits;
        }
    }
    // 区域大小仅作诊断记录(EBX 语义与 XCR0 当前值相关,写入前读到的值
    // 不一定是最终态);正确性由上面的子叶算术保证。
    let size = d0.ebx;
    (mask, size)
}

/// 每核调用:置 CR4.OSXSAVE 并写本核 XCR0。
///
/// BSP 在 boot 早期(首次用户线程调度前)调用;AP 在 ap_main 里调用同一函数。
/// 返回本核是否走 XSAVE 路径(CPU 无 XSAVE 时 false,核间一致)。
pub fn init_fpu_xsave() -> bool {
    // 掩码计算只做一次(BSP);AP 进来时已就绪,直接读。
    if !MASK_COMPUTED.swap(true, Ordering::AcqRel) {
        let (mask, size) = compute_mask();
        XSAVE_MASK.store(mask, Ordering::Relaxed);
        XSAVE_AREA_SIZE.store(size, Ordering::Relaxed);
    }
    let mask = XSAVE_MASK.load(Ordering::Relaxed);
    if mask == 0 {
        // 无 XSAVE:sched 回退 FXSAVE;OSFXSR/OSXMMEXCPT 已由 boot 侧置位。
        XSAVE_ENABLED.store(false, Ordering::Relaxed);
        crate::dmesg::log(
            crate::dmesg::LOG_INFO,
            "fpu: CPU lacks XSAVE, falling back to FXSAVE (SSE only)",
        );
        return false;
    }
    // 顺序:先 CR4.OSXSAVE(bit18),后 XSETBV(否则 #GP)。
    let cr4 = read_cr4();
    if cr4 & (1 << 18) == 0 {
        write_cr4(cr4 | (1 << 18));
    }
    unsafe { xsetbv(mask) };
    // 区域大小在 XCR0 应用后读(CPUID.0DH:0H.EBX 语义随 XCR0 变化),
    // 此时是启用掩码的权威值。
    XSAVE_AREA_SIZE.store(__cpuid_count(0xD, 0).ebx, Ordering::Relaxed);
    XSAVE_ENABLED.store(true, Ordering::Relaxed);
    let avx512 = mask & (1 << 5) != 0;
    crate::dmesg::log(
        crate::dmesg::LOG_INFO,
        if avx512 {
            "fpu: XCR0 = x87|SSE|AVX|AVX-512 (XSAVE enabled)"
        } else if mask & (1 << 2) != 0 {
            "fpu: XCR0 = x87|SSE|AVX (XSAVE enabled)"
        } else {
            "fpu: XCR0 = x87|SSE (XSAVE enabled, no AVX)"
        },
    );
    true
}
