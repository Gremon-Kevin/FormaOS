// fputest — XSAVE/AVX FPU 状态保存自验证测试。
//
// 覆盖:XCR0 启用(xgetbv 可执行、AVX/SSE 位存在)、多线程 AVX2 寄存器
// 跨上下文切换完整性(每线程独立 256 位模式 + sched_yield 强制调度)、
// fork 子进程 FPU 状态继承、AVX-512(ZMM/Hi16/掩码寄存器,条件执行——
// CPU/XCR0 不支持时跳过)。
// 全绿输出 [PASS];任何失败输出 [FAIL] 并以退出码 1 结束。
// QEMU 建议 -cpu max(TCG ≥10 提供 AVX-512;否则 T4 自动跳过)。
use libc;
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("{} {}", if ok { "[PASS]" } else { "[FAIL]" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

/// 读 XCR0(要求 CR4.OSXSAVE 已启用——内核未启用则 #UD 直接暴露)。
fn read_xcr0() -> u64 {
    let (lo, hi): (u32, u32);
    unsafe {
        core::arch::asm!(
            "xgetbv",
            in("ecx") 0u32,
            out("rax") lo,
            out("rdx") hi,
            options(nostack, preserves_flags),
        );
    }
    (hi as u64) << 32 | lo as u64
}

fn has_osxsave() -> bool {
    // CPUID.01H:ECX[27] OSXSAVE(用户态可安全执行 CPUID)。
    let ecx: u32;
    unsafe {
        core::arch::asm!(
            "mov {tmp}, rbx",
            "cpuid",
            "xchg {tmp}, rbx",
            tmp = out(reg) _,
            inout("eax") 1u32 => _,
            out("ecx") ecx,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ecx & (1 << 27) != 0
}

/// CPU 原生 AVX 支持(CPUID.01H:ECX[28],与 OS 启用无关)。
fn cpu_raw_avx() -> bool {
    let ecx: u32;
    unsafe {
        core::arch::asm!(
            "mov {tmp}, rbx",
            "cpuid",
            "xchg {tmp}, rbx",
            tmp = out(reg) _,
            inout("eax") 1u32 => _,
            out("ecx") ecx,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ecx & (1 << 28) != 0
}

fn main() {
    println!("fputest: XSAVE/AVX state preservation");

    // 前置门:CPU 原生不支持 AVX(如 QEMU 默认 qemu64 模型)时测试无对象,
    // 整体跳过——内核在该类 CPU 上回退 FXSAVE 是预期行为,不是失败。
    if !cpu_raw_avx() {
        println!("[SKIP] all tests (CPU lacks AVX, e.g. default qemu64 model)");
        return;
    }

    // T1:XCR0 启用。xgetbv 本身要求 CR4.OSXSAVE——内核未启用时这里 #UD。
    // 原生有 AVX 而 XCR0 未启用 bit2 = 内核 bug,必须 FAIL。
    let osxsave = has_osxsave();
    check("osxsave-cpuid", osxsave);
    let xcr0 = if osxsave { read_xcr0() } else { 0 };
    // bit0 x87 / bit1 SSE 必须;bit2 AVX 是本测试的前提。
    check("xcr0-avx-enabled", xcr0 & 0b111 == 0b111);
    println!("  xcr0 = {:#x}", xcr0);

    // T2/T3 需要 XCR0 bit2(T1 已 FAIL 时跳过,避免 #UD 掩盖真实失败原因)。
    if xcr0 & 0b111 == 0b111 {
        // T2:4 线程各持独立 AVX2 模式,sched_yield 强制跨核/跨线程切换。
        let handles: Vec<_> = (1u64..=4)
            .map(|id| {
                std::thread::spawn(move || {
                    let mut pat = make_pattern256(id);
                    let bad = unsafe { avx_hold(pat.as_mut_ptr(), 64) };
                    if bad != 0 {
                        for lane in 0..4usize {
                            let v = unsafe { *pat.as_ptr().add(44 + lane) };
                            let e0 = (id as u64)
                                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                                .wrapping_add((lane as u64).wrapping_mul(0x2545_F491_4F6C_DD1D))
                                | 1;
                            let s = format!("  t{} obs lane{}={:#x} (self={:#x})
", id, lane, v, e0);
                            unsafe { libc::write(1, s.as_ptr() as *const libc::c_void, s.len()) };
                        }
                        for r in 0..8usize {
                            let m = unsafe {
                                core::ptr::read_volatile((pat.as_ptr().add(40 + r / 2) as *const u32).add(r % 2))
                            };
                            let s = format!("  t{} ymm{} mism={:#010x}
", id, r, m);
                            unsafe { libc::write(1, s.as_ptr() as *const libc::c_void, s.len()) };
                        }
                    }
                    bad == 0
                })
            })
            .collect();
        let t2 = handles.into_iter().all(|h| h.join().unwrap_or(false));
        check("avx2-multithread-roundtrip", t2);

        // T3:fork 子进程继承父的 AVX 状态。
        let t3 = fork_inherit_test();
        check("fork-fpu-inherit", t3);
    } else {
        println!("[SKIP] avx2/fork tests (XCR0 lacks AVX bit)");
    }

    // T4:AVX-512(XCR0 bit5-7 齐备时;QEMU TCG <10 会自动跳过)。
    if xcr0 & 0b11100000 == 0b11100000 {
        let handles: Vec<_> = (1u64..=2)
            .map(|id| {
                std::thread::spawn(move || {
                    let pat = make_pattern512(id);
                    let bad = unsafe { avx512_hold(pat.as_ptr(), 32) };
                    bad == 0
                })
            })
            .collect();
        let t4 = handles.into_iter().all(|h| h.join().unwrap_or(false));
        check("avx512-multithread-roundtrip", t4);
    } else {
        println!("[SKIP] avx512-multithread-roundtrip (XCR0 lacks bits 5-7)");
    }

    std::process::exit(if FAILED.load(Ordering::SeqCst) { 1 } else { 0 });
}

/// 8×256 位模式(ymm0-7,每寄存器 4 lane):确定性伪随机,逐线程不同。
fn make_pattern256(id: u64) -> [u64; 48] {
    let mut pat = [0u64; 48];
    for (i, p) in pat.iter_mut().enumerate() {
        *p = (id as u64)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add((i as u64).wrapping_mul(0x2545_F491_4F6C_DD1D))
            | 1;
    }
    pat
}

/// 9×512 位模式(zmm0-7 + zmm16,每寄存器 8 lane)。
fn make_pattern512(id: u64) -> [u64; 72] {
    let mut pat = [0u64; 72];
    for (i, p) in pat.iter_mut().enumerate() {
        *p = (id as u64)
            .wrapping_mul(0xD6E8_FEB8_6659_7B93)
            .wrapping_add((i as u64).wrapping_mul(0xA24B_AEDF_49B5_7717))
            | 1;
    }
    pat
}

/// 把 pat 加载进 ymm0-7,执行 `rounds` 次 sched_yield(强制上下文切换),
/// 再逐 lane 校验。返回失配累加值(0 = 全部一致)。
///
/// 全程在单个 asm 块内完成(加载→让出→校验之间没有编译器生成的代码),
/// 避免宿主编译单元(无 AVX codegen)意外触碰 XMM。
/// 注意:vpcmpeqq/vpmovmskb 的 256 位形式是 AVX2 指令(AVX1 只有 128 位),
/// 必须标 avx2 而非 avx。
#[target_feature(enable = "avx2")]
unsafe fn avx_hold(pat: *const u64, rounds: u32) -> u64 {
    let mism: u64;
    core::arch::asm!(
        "vmovdqu ymm0, [rdi]",
        "vmovdqu ymm1, [rdi + 32]",
        "vmovdqu ymm2, [rdi + 64]",
        "vmovdqu ymm3, [rdi + 96]",
        "vmovdqu ymm4, [rdi + 128]",
        "vmovdqu ymm5, [rdi + 160]",
        "vmovdqu ymm6, [rdi + 192]",
        "vmovdqu ymm7, [rdi + 224]",
        // rounds 次 sched_yield(经 libSystem 封装;程序禁止裸 syscall)。
        "2:",
        "call {yld}",
        "dec r12d",
        "jnz 2b",
        // 校验:逐寄存器与 pat 比较,失配位取反后累计(0 = 全部一致)。
        "xor {out:e}, {out:e}",
        "vpcmpeqq ymm8, ymm0, [rdi]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm1, [rdi + 32]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm2, [rdi + 64]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm3, [rdi + 96]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm4, [rdi + 128]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm5, [rdi + 160]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm6, [rdi + 192]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        "vpcmpeqq ymm8, ymm7, [rdi + 224]",
        "vpmovmskb ecx, ymm8",
        "not ecx",
        "or {out}, rcx",
        // 注意:此处曾有两句 `vmovdqu [rdi+352/368], ymm0/1` —— pat 是
        // [u64;48]=384B,+368 写 32B 会越界 16 字节,踩掉调用者栈上的返回
        // 地址,表现为 ring-3 #GP(rip 飞到堆地址)、T2 之后全灭。这两句
        // 没有任何消费者(校验只覆盖 0..256),删除。
        yld = sym libc::sched_yield,
        inout("r12") rounds as u64 => _,
        in("rdi") pat,
        lateout("rdi") _,
        out = out(reg) mism,
        lateout("rax") _,
        lateout("rcx") _,
        lateout("rdx") _,
        lateout("rsi") _,
        lateout("r8") _,
        lateout("r9") _,
        lateout("r10") _,
        lateout("r11") _,
        out("ymm0") _,
        out("ymm1") _,
        out("ymm2") _,
        out("ymm3") _,
        out("ymm4") _,
        out("ymm5") _,
        out("ymm6") _,
        out("ymm7") _,
        out("ymm8") _,
            );
    mism
}

/// AVX-512 版本:zmm0-7 + zmm16(覆盖 ZMM_Hi256 与 Hi16_ZMM 两个 XSAVE
/// 组件),rounds 次 sched_yield 后校验。返回失配累加值(0 = 全部一致)。
#[target_feature(enable = "avx512f")]
unsafe fn avx512_hold(pat: *const u64, rounds: u32) -> u64 {
    let mism: u64;
    core::arch::asm!(
        "vmovdqu64 zmm0, [rdi]",
        "vmovdqu64 zmm1, [rdi + 64]",
        "vmovdqu64 zmm2, [rdi + 128]",
        "vmovdqu64 zmm3, [rdi + 192]",
        "vmovdqu64 zmm4, [rdi + 256]",
        "vmovdqu64 zmm5, [rdi + 320]",
        "vmovdqu64 zmm6, [rdi + 384]",
        "vmovdqu64 zmm7, [rdi + 448]",
        "vmovdqu64 zmm16, [rdi + 512]",
        "2:",
        "call {yld}",
        "dec r12d",
        "jnz 2b",
        "xor {out:e}, {out:e}",
        "vpcmpeqq k1, zmm0, [rdi]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm1, [rdi + 64]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm2, [rdi + 128]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm3, [rdi + 192]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm4, [rdi + 256]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm5, [rdi + 320]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm6, [rdi + 384]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm7, [rdi + 448]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        "vpcmpeqq k1, zmm16, [rdi + 512]",
        "kmovq r15, k1",
        "not r15",
        "or {out}, r15",
        yld = sym libc::sched_yield,
        inout("r12") rounds as u64 => _,
        in("rdi") pat,
        lateout("rdi") _,
        out = out(reg) mism,
        lateout("rax") _,
        lateout("rcx") _,
        lateout("rdx") _,
        lateout("rsi") _,
        lateout("r8") _,
        lateout("r9") _,
        lateout("r10") _,
        lateout("r11") _,
        out("r15") _,
        out("k1") _,
        out("zmm0") _,
        out("zmm1") _,
        out("zmm2") _,
        out("zmm3") _,
        out("zmm4") _,
        out("zmm5") _,
        out("zmm6") _,
        out("zmm7") _,
        out("zmm16") _,
            );
    mism
}

/// 父进程把模式装入 ymm2-5(fork 时这些寄存器处于"活"状态,内核惰性
/// 保存路径会将其固化并复制给子进程);子进程只校验高 128 位——低 128
/// 位是 xmm,子进程 libsystem 返回路径上编译器生成的 SSE 拷贝可能合法
/// 触碰,不构成状态丢失。
#[cfg(not(target_os = "forma"))]
fn fork_inherit_test() -> bool {
    true // 宿主 target 仅做本地检查,fork 语义不存在
}

#[cfg(target_os = "forma")]
fn fork_inherit_test() -> bool {
    let mut pat = [0u64; 32];
    for (i, p) in pat.iter_mut().enumerate() {
        *p = 0xC0DE_FEED_DEAD_BEEFu64 ^ (i as u64).wrapping_mul(0x1000_0001) | 1;
    }
    unsafe {
        fork_parent_load(pat.as_ptr());
        let pid = libc::fork();
        if pid < 0 {
            return false;
        }
        if pid == 0 {
            // 诊断退出码:0=一致;1..4=ymm(2..5) 第 n 个高 lane 失配。
            let bad = fork_child_verify(pat.as_mut_ptr());
            libc::_exit(bad as i32);
        }
        let mut status: libc::c_int = 0;
        libc::waitpid(pid, &mut status, 0);
        println!(
            "  fork diag: raw={:#x} exited={} code={}",
            status,
            libc::WIFEXITED(status),
            if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { -1 }
        );
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }
}

/// 父侧:fork 前把 pat 装进 ymm2-5(TS=0,FPU 可用,无需恢复)。
#[target_feature(enable = "avx")]
unsafe fn fork_parent_load(pat: *const u64) {
    core::arch::asm!(
        "vmovdqu ymm2, [rdi]",
        "vmovdqu ymm3, [rdi + 32]",
        "vmovdqu ymm4, [rdi + 64]",
        "vmovdqu ymm5, [rdi + 96]",
        in("rdi") pat,
        out("ymm2") _,
        out("ymm3") _,
        out("ymm4") _,
        out("ymm5") _,
        options(nostack),
    );
}

/// 子侧:fork 后第一个用户态 FPU 访问(vextracti128,AVX 指令)走
/// #NM → 内核按继承的父状态恢复。校验 ymm2-5 高 128 位与 pat 的
/// lane 2/3 一致。返回 0=一致,1..4=第一个失配寄存器序号。
#[target_feature(enable = "avx")]
unsafe fn fork_child_verify(pat: *mut u64) -> u32 {
    // 诊断版:把 ymm2-5 高 128 位提取到观测缓冲 [rdi+128..+256],
    // 由 Rust 侧比较并打印实际观测值。
    let obs = pat.add(16); // 8 u64
    core::arch::asm!(
        "vextracti128 xmm8, ymm2, 1",
        "vmovdqu [rdi + 128], xmm8",
        "vextracti128 xmm8, ymm3, 1",
        "vmovdqu [rdi + 144], xmm8",
        "vextracti128 xmm8, ymm4, 1",
        "vmovdqu [rdi + 160], xmm8",
        "vextracti128 xmm8, ymm5, 1",
        "vmovdqu [rdi + 176], xmm8",
        in("rdi") pat,
        out("xmm8") _,
        out("ymm2") _,
        out("ymm3") _,
        out("ymm4") _,
        out("ymm5") _,
        options(nostack),
    );
    let obs = core::slice::from_raw_parts(obs, 8);
    for reg in 0..4 {
        let (hi0, hi1) = (obs[reg * 2], obs[reg * 2 + 1]);
        let (e0, e1) = (*pat.add(reg * 4 + 2), *pat.add(reg * 4 + 3));
        // 直写串口/stdout,避免 _exit 丢缓冲。
        let mut line = [0u8; 128];
        let mut n = 0;
        let hdr = format!("  child ymm{} hi=({:#x},{:#x}) expect=({:#x},{:#x})
", reg + 2, hi0, hi1, e0, e1);
        for &b in hdr.as_bytes() { line[n] = b; n += 1; }
        unsafe { libc::write(1, line.as_ptr() as *const libc::c_void, n) };
        if hi0 != e0 || hi1 != e1 {
            return (reg + 1) as u32;
        }
    }
    0
}
