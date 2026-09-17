
// ptracestress — ptrace 精简实现回归测试（P2 场景关键路径）。
//
// 覆盖：
//   1) TRACEME：子进程声明接受父进程跟踪。
//   2) syscall-stop：子进程下一次 syscall（getpid）入口停，父 waitpid
//      立即收到 WIFSTOPPED(0x7f7f)。
//   3) GETREGS：快照中 orig_rax 应等于 getpid 的 syscall 号 20。
//   4) PEEKDATA/POKEDATA：父进程跨进程读写子进程全局变量。
//   5) CONT：子进程恢复；随后退出，父 waitpid 收到 WIFEXITED。
//
// 任何一步失败打印 FAIL 并退出码非零；全部通过打印 PASS。
#![feature(restricted_std)]


use std::io::Write;

const SYS_fork: u64 = 2;
const SYS_write: u64 = 4;
const SYS_getpid: u64 = 20;
const SYS_port_create: u64 = 320;
const SYS_port_send: u64 = 321;
const SYS_port_recv: u64 = 322;
const SYS_ptrace: u64 = 101;
const SYS_waitpid: u64 = 114;
const SYS_exit: u64 = 1;

const PTRACE_TRACEME: u64 = 0;
const PTRACE_PEEKDATA: u64 = 2;
const PTRACE_POKEDATA: u64 = 5;
const PTRACE_CONT: u64 = 7;
const PTRACE_GETREGS: u64 = 12;

const W_STOPPED: u32 = 0x7f7f; // WIFSTOPPED 状态值（与内核 PTRACE_STOP_STATUS 一致）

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
fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall5(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, lateout("rcx") _, lateout("r11") _);
    }
    r
}

fn fail(msg: &str) -> ! {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[ptracestress] FAIL: ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    unsafe { core::arch::asm!("syscall", in("rax") SYS_exit, in("rdi") 1u64, options(nostack)); }
    loop { core::hint::spin_loop(); }
}

fn ok(msg: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[ptracestress] ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
}

// 子进程要暴露给父进程改写的全局变量。
static mut VAL: u64 = 0x1111_2222_3333_4444;
// 对照探针：同进程另一个 static，用于判断 VAL 地址异常是
// "个别符号重定位错" 还是 "整个镜像加载基址错"。
static mut CANARY: u64 = 0xdead_beef_cafe_f00d;
const MUTATED: u64 = 0xDEAD_BEEF_CAFE_F00D;

// 逐字符打印：每个字符一次 write syscall，不用中间数组/栈拷贝，
// 规避 forma target 下大栈数组被优化/栈帧错位导致 hex 打印成
// 固定垃圾值（0x0e697e2582440000 之类 60 位假地址）的问题。
fn putc(c: u8) {
    let b = [c];
    let _ = syscall3(SYS_write, 1, b.as_ptr() as u64, 1);
}
fn put_tag(tag: &[u8]) {
    for &c in tag {
        putc(c);
    }
}
fn put_hex_u64(v: u64) {
    putc(b'0');
    putc(b'x');
    for i in (0..16).rev() {
        let nib = ((v >> (i * 4)) & 0xF) as u8;
        putc(if nib < 10 { b'0' + nib } else { b'a' + nib - 10 });
    }
    putc(b'\n');
}

fn main() {
    // Port 消息通道（IPC 主机制）：父创建，子继承 cap 后 send 地址，父 recv。
    let port_fd = syscall1(SYS_port_create, 0);
    if port_fd < 0 {
        fail("port create");
    }
    let child = syscall0(SYS_fork);
    if child < 0 {
        fail("fork");
    }
    if child == 0 {
        // ---- 子进程 ----
        let addr = unsafe { &raw const VAL as u64 };
        let canary = unsafe { &raw const CANARY as u64 };
        let main_addr = main as usize as u64;
        put_tag(b"[child] VAL=0x");
        put_hex_u64(addr);
        put_tag(b"[child] CAN=0x");
        put_hex_u64(canary);
        put_tag(b"[child] MAIN=0x");
        put_hex_u64(main_addr);
        // 把 VAL 地址（原始 u64，8 字节）发给父进程。
        let ab = addr.to_le_bytes();
        if syscall5(SYS_port_send, port_fd as u64, ab.as_ptr() as u64, 8, 0, 0) < 0 {
            fail("child send addr");
        }
        // 声明被跟踪：下一次 syscall 入口将停。
        if syscall1(SYS_ptrace, PTRACE_TRACEME) < 0 {
            fail("child ptrace traceme");
        }
        // 触发一次 syscall-stop（getpid）。
        let _ = syscall0(SYS_getpid);
        // CONT 之后：校验父进程 POKEDATA 是否写入了我们的变量。
        let v = unsafe { VAL };
        if v != MUTATED {
            fail("child VAL not mutated by tracer");
        }
        if syscall5(SYS_port_send, port_fd as u64, b"P\n".as_ptr() as u64, 2, 0, 0) < 0 {
            fail("child send confirm");
        }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }

    // ---- 父进程 ----
    let cpid = child as u32;
    // 读子进程发来的 VAL 地址（原始 u64，8 字节）。
    let mut ab = [0u8; 8];
    let n = syscall5(SYS_port_recv, port_fd as u64, ab.as_mut_ptr() as u64, 8, 0, 0);
    if n != 8 {
        fail("parent recv addr");
    }
    let val_addr = u64::from_le_bytes(ab);
    put_tag(b"[parent] recv u64=0x");
    put_hex_u64(val_addr);
    ok("got child VAL address");

    // 第一次 waitpid：应收到 ptrace-stop（WIFSTOPPED）。
    let mut status: u32 = 0;
    let r = syscall3(SYS_waitpid, cpid as u64, (&mut status as *mut u32) as u64, 0);
    if r != cpid as i64 {
        fail("waitpid #1 pid");
    }
    if status != W_STOPPED {
        fail("waitpid #1 not stopped");
    }
    ok("waitpid #1 = WIFSTOPPED");

    // GETREGS：验证快照（orig_rax 应为 getpid=20）。
    let mut regs = [0u64; 27];
    if syscall4(SYS_ptrace, PTRACE_GETREGS, cpid as u64, 0, regs.as_mut_ptr() as u64) < 0 {
        fail("ptrace getregs");
    }
    if regs[15] != SYS_getpid {
        fail("getregs orig_rax != getpid");
    }
    ok("GETREGS orig_rax == getpid");

    // PEEKDATA：读子进程全局变量，应等于初始值。
    let mut word: u64 = 0;
    if syscall4(SYS_ptrace, PTRACE_PEEKDATA, cpid as u64, val_addr, (&mut word as *mut u64) as u64) < 0 {
        fail("ptrace peekdata");
    }
    if word != 0x1111_2222_3333_4444 {
        fail("peekdata value");
    }
    ok("PEEKDATA initial value");

    // POKEDATA：改写子进程全局变量。
    if syscall4(SYS_ptrace, PTRACE_POKEDATA, cpid as u64, val_addr, MUTATED) < 0 {
        fail("ptrace pokedata");
    }
    ok("POKEDATA mutated child VAL");

    // CONT：子进程恢复，跑完并退出。
    if syscall4(SYS_ptrace, PTRACE_CONT, cpid as u64, 0, 0) < 0 {
        fail("ptrace cont");
    }

    // 第二次 waitpid：应收到退出（WIFEXITED，code 0）。
    status = 0;
    let r = syscall3(SYS_waitpid, cpid as u64, (&mut status as *mut u32) as u64, 0);
    if r != cpid as i64 {
        fail("waitpid #2 pid");
    }
    if status & 0x7f != 0 || (status >> 8) as u8 != 0 {
        fail("waitpid #2 not clean exit");
    }
    ok("waitpid #2 = WIFEXITED(0)");

    // 子进程写回的确认字节。
    let mut b = [0u8; 2];
    let n = syscall5(SYS_port_recv, port_fd as u64, b.as_mut_ptr() as u64, 2, 0, 0);
    if n != 2 || b[0] != b'P' {
        fail("child confirmation missing");
    }

    let mut out = std::io::stdout();
    let _ = out.write_all(b"[ptracestress] PASS\n");
    syscall1(SYS_exit, 0);
    loop { core::hint::spin_loop(); }
}
