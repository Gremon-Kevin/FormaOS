
// rtstress — S1 实时调度类回归测试（SCHED_FIFO/RR + POSIX sched_* syscall）。
//
// 覆盖：
//   1) sched_setscheduler/getparam/getscheduler：设 FIFO 255 后读写校验。
//   2) RT 抢占普通线程：父进程（默认 OTHER 128）忙循环时，子进程设为
//      SCHED_FIFO 255 忙循环——子应几乎立即获得 CPU 并先完成（父推进很少）。
//   3) FIFO 同优先级不轮转：两个 FIFO 255 进程 A(长)/B(短)——A 先入队先跑
//      完，B 在 A 完成后才运行（B 完成时间 >= A 完成时间）。
//      若错误地按时间片轮转（RR 语义），B 会先完成 → 本步 FAIL。
//
// 全部通过打印 [rtstress] PASS，任一失败打印 FAIL 并以非零码退出。
#![feature(restricted_std)]


use std::io::Write;

const SYS_exit: u64 = 1;
const SYS_fork: u64 = 2;
const SYS_write: u64 = 4;
const SYS_mmap: u64 = 90;
const SYS_waitpid: u64 = 114;
const SYS_clock_gettime: u64 = 228;
const SYS_sched_getparam: u64 = 143;
const SYS_sched_setscheduler: u64 = 144;
const SYS_sched_getscheduler: u64 = 145;

const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const MAP_SHARED: u64 = 0x01;
const MAP_ANON: u64 = 0x20;

const SCHED_FIFO: i32 = 1;

const RT_PRIO: i32 = 255;
const RT_WORK: u64 = 5_000_000;
const PARENT_WORK: u64 = 20_000_000;
const A_WORK: u64 = 8_000_000;
const B_WORK: u64 = 2_000_000;

#[repr(C)]
struct SchedParam {
    sched_priority: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Shared {
    v1_policy: i32,
    v1_prio: i32,
    v1_rt_start: u64,
    v1_rt_end: u64,
    v1_parent_at_rt_end: u64,
    v2_a_end: u64,
    v2_b_end: u64,
}

fn syscall0(n: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall6(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f, lateout("rcx") _, lateout("r11") _);
    }
    r
}

fn fail(msg: &str) -> ! {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[rtstress] FAIL: ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    unsafe { core::arch::asm!("syscall", in("rax") SYS_exit, in("rdi") 1u64, options(nostack)); }
    loop { core::hint::spin_loop(); }
}

fn ok(msg: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[rtstress] ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// 3 参 waitpid（显式 options=0）+ 状态校验：返回时子进程应正常退出。
fn wait_child(pid: i64, what: &str) {
    let mut status: i64 = 0;
    let r = syscall3(SYS_waitpid, pid as u64, &mut status as *mut i64 as u64, 0);
    if r != pid {
        fail(what);
    }
    if status != 0 {
        let _ = write!(std::io::stdout(), "[rtstress] FAIL: {} status=0x{:x}\n", what, status);
        syscall1(SYS_exit, 1);
        loop { core::hint::spin_loop(); }
    }
}

fn now_ns() -> u64 {
    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }
    let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
    syscall2(SYS_clock_gettime, 1, &mut ts as *mut Timespec as u64);
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// 设当前线程为 SCHED_FIFO RT_PRIO；失败返回错误码（>0）。
fn become_rt() -> i32 {
    let param = SchedParam { sched_priority: RT_PRIO };
    let r = syscall3(
        SYS_sched_setscheduler,
        0,
        SCHED_FIFO as u64,
        &param as *const SchedParam as u64,
    );
    if r != 0 {
        return (-r) as i32;
    }
    let pol = syscall1(SYS_sched_getscheduler, 0);
    if pol != SCHED_FIFO as i64 {
        return 100 + (-pol) as i32;
    }
    let mut p = SchedParam { sched_priority: 0 };
    let r2 = syscall2(SYS_sched_getparam, 0, &mut p as *mut SchedParam as u64);
    if r2 != 0 || p.sched_priority != RT_PRIO {
        return 200;
    }
    0
}

/// 忙循环 n 次；若 stop 非空，每 65536 次 volatile 读一次，非 0 提前返回
/// 当前迭代计数。返回实际完成的迭代数。返回值经 black_box 防优化。
fn busy(n: u64, stop: *const u64) -> u64 {
    let mut acc = 0u64;
    let mut i = 0u64;
    while i < n {
        acc = acc.wrapping_add(i).wrapping_mul(2654435761);
        if !stop.is_null() && (i & 0xFFFF) == 0 {
            if unsafe { core::ptr::read_volatile(stop) } != 0 {
                core::hint::black_box(acc);
                return i;
            }
        }
        i += 1;
    }
    core::hint::black_box(acc);
    i
}

fn main() {
    let base = syscall6(
        SYS_mmap,
        0,
        4096,
        PROT_READ | PROT_WRITE,
        MAP_SHARED | MAP_ANON,
        0,
        0,
    );
    if base < 0 || base as u64 == u64::MAX {
        fail("mmap shared");
    }
    let shm = base as u64 as *mut Shared;
    unsafe {
        core::ptr::write_volatile(shm, Shared {
            v1_policy: 0,
            v1_prio: 0,
            v1_rt_start: 0,
            v1_rt_end: 0,
            v1_parent_at_rt_end: 0,
            v2_a_end: 0,
            v2_b_end: 0,
        });
    }

    // ---- 验证 1：RT 抢占普通线程 ----
    let child = syscall0(SYS_fork);
    if child < 0 {
        fail("fork v1");
    }
    if child == 0 {
        // 子：设 FIFO 255，忙循环 RT_WORK，记录起止时刻。
        let e = become_rt();
        if e != 0 {
            unsafe { core::ptr::write_volatile(&mut (*shm).v1_policy, -e); }
            syscall1(SYS_exit, 0);
        }
        unsafe {
            core::ptr::write_volatile(&mut (*shm).v1_policy, SCHED_FIFO);
            core::ptr::write_volatile(&mut (*shm).v1_prio, RT_PRIO);
            core::ptr::write_volatile(&mut (*shm).v1_rt_start, now_ns());
        }
        busy(RT_WORK, core::ptr::null());
        unsafe {
            core::ptr::write_volatile(&mut (*shm).v1_rt_end, now_ns());
        }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }
    // 父：忙循环并观察子是否抢先完成。
    unsafe {
        core::ptr::write_volatile(
            &mut (*shm).v1_parent_at_rt_end,
            busy(PARENT_WORK, &(*shm).v1_rt_end),
        );
    }
    wait_child(child, "v1 child waitpid");
    let v1 = unsafe { *shm };
    if v1.v1_policy != SCHED_FIFO {
        fail(&format!("v1 sched class not FIFO (policy={})", v1.v1_policy));
    }
    if v1.v1_prio != RT_PRIO {
        fail(&format!("v1 prio not 255 (prio={})", v1.v1_prio));
    }
    // 时钟为 tick 粒度（10ms），QEMU 下短任务可能同一 tick 完成——
    // 只要求 rt_end 非 0（RT 工作确实跑完并写回共享页）。
    if v1.v1_rt_end == 0 {
        fail("v1 rt did not run");
    }
    let rt_elapsed = v1.v1_rt_end.saturating_sub(v1.v1_rt_start);
    if v1.v1_parent_at_rt_end >= PARENT_WORK / 2 {
        let _ = write!(
            std::io::stdout(),
            "[rtstress] FAIL: RT did not preempt parent (parent progressed {} of {})\n",
            v1.v1_parent_at_rt_end, PARENT_WORK
        );
        syscall1(SYS_exit, 1);
        loop { core::hint::spin_loop(); }
    }
    ok("sched class set OK");
    ok(&format!(
        "RT preempts OTHER OK (parent_at_rt_end={} rt_elapsed={}ns)",
        v1.v1_parent_at_rt_end, rt_elapsed
    ));

    // ---- 验证 2：FIFO 同优先级不轮转（A 长先跑完，B 短后完成）----
    let a = syscall0(SYS_fork);
    if a < 0 {
        fail("fork v2 A");
    }
    if a == 0 {
        let e = become_rt();
        if e != 0 {
            syscall1(SYS_exit, 30 + e as u64);
        }
        busy(A_WORK, core::ptr::null());
        unsafe {
            core::ptr::write_volatile(&mut (*shm).v2_a_end, now_ns());
        }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }
    let b = syscall0(SYS_fork);
    if b < 0 {
        fail("fork v2 B");
    }
    if b == 0 {
        let e = become_rt();
        if e != 0 {
            syscall1(SYS_exit, 30 + e as u64);
        }
        busy(B_WORK, core::ptr::null());
        unsafe {
            core::ptr::write_volatile(&mut (*shm).v2_b_end, now_ns());
        }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }
    wait_child(a, "v2 A waitpid");
    wait_child(b, "v2 B waitpid");
    let v2 = unsafe { *shm };
    if v2.v2_a_end == 0 || v2.v2_b_end == 0 {
        fail("v2 A/B did not run");
    }
    // FIFO：A 先入队先跑完 → B 在 A 之后完成（b_end >= a_end）。
    // 若错误地按时间片轮转，B（工作量小）会先完成 → 这里 FAIL。
    if v2.v2_b_end < v2.v2_a_end {
        let _ = write!(
            std::io::stdout(),
            "[rtstress] FAIL: FIFO rotated (B finished before A: a_end={} b_end={})\n",
            v2.v2_a_end, v2.v2_b_end
        );
        syscall1(SYS_exit, 1);
        loop { core::hint::spin_loop(); }
    }
    ok("FIFO no-timeslice OK (A finishes before B)");

    let mut out = std::io::stdout();
    let _ = out.write_all(b"[rtstress] PASS\n");
    let _ = out.flush();
    syscall1(SYS_exit, 0);
    loop { core::hint::spin_loop(); }
}
