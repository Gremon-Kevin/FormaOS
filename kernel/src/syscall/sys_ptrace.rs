// sys_ptrace.rs — ptrace 精简实现（TRACEME / PTRACE_SYSCALL 入口停 /
// PEEK / POKE / GETREGS / SETREGS / CONT / SYSCALL / DETACH）。
//
// 模型：
//   - TRACEME：进程声明接受父进程跟踪；下一次 syscall 入口停。
//   - 入口停：保存寄存器快照（Linux user_regs_struct 布局）→ trace_mode=2
//     → 唤醒 tracer（若其阻塞在 waitpid）→ 自旋让出 CPU，直到 tracer 发
//     CONT/SYSCALL/DETACH 改变 trace_mode。
//   - waitpid 集成：目标处于 trace_mode==2 且未报告过 → 立即返回
//     status=0x7f（WIFSTOPPED），并把 trace_reported 置位。
//   - PEEK/POKE：目标须处于 stop（无并发用户执行），在内核切换其页表
//     后直接读写（教学语义，不含 ptrace 访问权限位检查）。
//   - GETREGS/SETREGS：27×u64 Linux user_regs_struct；SETREGS 只写回
//     快照，不修改正在执行的 trap frame（CONT 后按新快照语义由 tracer
//     自行处理，FormaOS 当前不注入）。

use super::*;
use crate::idt::TrapFrame;

// ptrace 请求号（Linux x86_64 子集）。
const PTRACE_TRACEME: u64 = 0;
const PTRACE_PEEKTEXT: u64 = 1;
const PTRACE_PEEKDATA: u64 = 2;
const PTRACE_POKETEXT: u64 = 4;
const PTRACE_POKEDATA: u64 = 5;
const PTRACE_CONT: u64 = 7;
const PTRACE_SINGLESTEP: u64 = 9;
const PTRACE_GETREGS: u64 = 12;
const PTRACE_SETREGS: u64 = 13;
const PTRACE_ATTACH: u64 = 16;
const PTRACE_DETACH: u64 = 17;
const PTRACE_SYSCALL: u64 = 24;

/// ptrace-stop 时 wait 报告的状态值：低 8 位 0x7f 表示 WIFSTOPPED，
/// 高 8 位为停止信号（Linux 惯例用 0x7f 表示"ptrace 内部 stop"）。
pub const PTRACE_STOP_STATUS: u32 = 0x7f7f;

/// sys_ptrace(request, pid, addr, data)
pub(super) fn sys_ptrace(request: u64, pid: u64, addr: u64, data: u64) -> i64 {
    match request {
        PTRACE_TRACEME => {
            let me = sched::current_pid();
            let ppid = {
                let procs = process::table_locked();
                procs
                    .iter()
                    .find(|p| p.pid == me)
                    .map(|p| p.ppid)
                    .unwrap_or(0)
            };
            if ppid == 0 {
                return EPERM as i64;
            }
            let mut procs = process::table_locked();
            let p = match procs.iter_mut().find(|p| p.pid == me) {
                Some(p) => p,
                None => return ESRCH as i64,
            };
            if p.tracer != 0 {
                return EPERM as i64;
            }
            p.tracer = ppid;
            p.trace_mode = 1;
            // 0→非零:通知 ptrace_syscall_enter 的零计数快路径失效。
            crate::process::TRACED_PROCS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            0
        }
        PTRACE_ATTACH => {
            // 精简：ATTACH 仅支持父对子，语义与 TRACEME 对齐（标记跟踪）。
            let me = sched::current_pid();
            let mut procs = process::table_locked();
            let p = match procs.iter_mut().find(|p| p.pid == pid as u32 && p.is_alive()) {
                Some(p) => p,
                None => return ESRCH as i64,
            };
            if p.ppid != me {
                return EPERM as i64;
            }
            if p.tracer != 0 {
                // 已有 tracer:覆盖会破坏 TRACED_PROCS 计数配对。
                return EPERM as i64;
            }
            p.tracer = me;
            p.trace_mode = 1;
            p.trace_reported = false;
            crate::process::TRACED_PROCS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            0
        }
        PTRACE_PEEKTEXT | PTRACE_PEEKDATA => {
            if !check_target(pid as u32) {
                return ESRCH as i64;
            }
            let word = match peek_word(pid as u32, addr) {
                Ok(w) => w,
                Err(e) => {
                    // 调试：translate 失败时打印子进程 VMA 区间 + RIP，
                    // 判断目标地址是否落在任何映射内（VAL 地址异常排查）。
                    let procs = process::table_locked();
                    if let Some(p) = procs.iter().find(|p| p.pid == pid as u32) {
                        // dump RIP 处 16 字节指令（经目标进程页表 translate），
                        // 对照 ELF 文件中的指令（lea 的 disp 是否被重定位改掉）。
                        let rip = p.ptrace_regs[16];
                        let buf = crate::vmm::translate(&p.page_dir, rip);
                        match buf {
                            Some(frame) => {
                                let phys = frame + (rip & 0xfff);
                                let win = crate::vmm::phys_win(phys);
                                let mut ib = [0u8; 16];
                                for (j, b) in ib.iter_mut().enumerate() {
                                    *b = unsafe { *win.add(j) };
                                }
                            }
                            None => {
                            }
                        }
                        let mut i = 0u64;
                        for v in p.vmas.iter() {
                            i += 1;
                            if i >= 24 { break; }
                        }
                    }
                    drop(procs);
                    return e;
                }
            };
            if data != 0 && check_user_ptr(data, 8).is_err() {
                return EFAULT as i64;
            }
            if data != 0 {
                let bytes = word.to_le_bytes();
                
                if copy_to_user(data, &bytes).is_err() {
                    return EFAULT as i64;
                }
                0
            } else {
                word as i64
            }
        }
        PTRACE_POKETEXT | PTRACE_POKEDATA => {
            if !check_target(pid as u32) {
                return ESRCH as i64;
            }
            if let Err(e) = poke_word(pid as u32, addr, data) {
                return e;
            }
            0
        }
        PTRACE_GETREGS => {
            if check_user_ptr(data, 27 * 8).is_err() {
                return EFAULT as i64;
            }
            // 锁内只做快照拷贝，锁外再 copy_to_user：copy_to_user 内部
            // 会重新取进程表锁，持锁调用即同核自旋锁重入死锁。
            let mut regs = [0u64; 27];
            {
                let procs = process::table_locked();
                let p = match procs.iter().find(|p| p.pid == pid as u32 && p.trace_mode == 2) {
                    Some(p) => p,
                    None => return ESRCH as i64,
                };
                regs.copy_from_slice(&p.ptrace_regs);
            }
            for (i, w) in regs.iter().enumerate() {
                
                if copy_to_user(data + (i as u64) * 8, &w.to_le_bytes()).is_err() {
                    return EFAULT as i64;
                }
            }
            0
        }
        PTRACE_SETREGS => {
            if check_user_ptr(data, 27 * 8).is_err() {
                return EFAULT as i64;
            }
            // 锁外读入用户寄存器快照，锁内一次写回（同 GETREGS 锁序）。
            let mut regs = [0u64; 27];
            for i in 0..27u64 {
                let mut buf = [0u8; 8];
                
                if copy_from_user(data + i * 8, &mut buf).is_err() {
                    return EFAULT as i64;
                }
                regs[i as usize] = u64::from_le_bytes(buf);
            }
            let mut procs = process::table_locked();
            let p = match procs.iter_mut().find(|p| p.pid == pid as u32 && p.trace_mode == 2) {
                Some(p) => p,
                None => return ESRCH as i64,
            };
            p.ptrace_regs.copy_from_slice(&regs);
            0
        }
        PTRACE_CONT | PTRACE_SYSCALL | PTRACE_SINGLESTEP | PTRACE_DETACH => {
            let me = sched::current_pid();
            let mut procs = process::table_locked();
            let p = match procs.iter_mut().find(|p| p.pid == pid as u32 && p.tracer == me) {
                Some(p) => p,
                None => return ESRCH as i64,
            };
            if request == PTRACE_DETACH {
                p.tracer = 0;
                p.trace_mode = 0;
                // 非零→0:计数归还,之后无人被跟踪时入口钩子恢复零锁快路径。
                crate::process::TRACED_PROCS.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
            } else if request == PTRACE_SINGLESTEP {
                // 单步：置 trace_mode=3，恢复时由 trap_handler 置 RFLAGS.TF
                p.trace_mode = 3;
            } else {
                p.trace_mode = if request == PTRACE_SYSCALL { 1 } else { 0 };
            }
            drop(procs);
            // 目标若自旋在 ptrace-stop 轮询中，改 mode 后自行恢复；
            // 若其处于 Sleeping/Blocked，唤醒之。
            crate::sched::wake_thread(pid as u32, 0);
            0
        }
        _ => EINVAL as i64,
    }
}

/// 目标是否处于"可被读写内存/寄存器"的 stop 状态（或被跟踪）。
fn check_target(pid: u32) -> bool {
    let me = sched::current_pid();
    process::table_locked()
        .iter()
        .any(|p| p.pid == pid && p.tracer == me && (p.trace_mode == 2 || p.trace_mode == 1))
}

/// 读目标进程虚拟地址 [addr, addr+8) 的一个 word。
fn peek_word(pid: u32, addr: u64) -> Result<u64, i64> {
    if addr % 8 != 0 {
        return Err(EIO as i64);
    }
    let pd = {
        let procs = process::table_locked();
        match procs.iter().find(|p| p.pid == pid) {
            Some(p) => p.page_dir,
            None => return Err(ESRCH as i64),
        }
    };
    if pd.phys == 0 {
        return Err(EIO as i64);
    }
    let mut word = 0u64;
    let ok = vmm::with_user_page_tables(|| {
        let phys = match vmm::translate(&pd, addr) {
            Some(x) => x,
            None => return false,
        };
        let src = vmm::phys_win(phys) as *const u8;
        let mut buf = [0u8; 8];
        unsafe {
            core::ptr::copy_nonoverlapping(src, buf.as_mut_ptr(), 8);
        }
        word = u64::from_le_bytes(buf);
        true
    });
    if !ok {
        return Err(EIO as i64);
    }
    Ok(word)
}

/// 写一个 word 到目标进程虚拟地址 [addr, addr+8)。
fn poke_word(pid: u32, addr: u64, data: u64) -> Result<(), i64> {
    if addr % 8 != 0 {
        return Err(EIO as i64);
    }
    let pd = {
        let procs = process::table_locked();
        match procs.iter().find(|p| p.pid == pid) {
            Some(p) => p.page_dir,
            None => return Err(ESRCH as i64),
        }
    };
    if pd.phys == 0 {
        return Err(EIO as i64);
    }
    let bytes = data.to_le_bytes();
    let ok = vmm::with_user_page_tables(|| {
        let phys = match vmm::translate(&pd, addr) {
            Some(x) => x,
            None => return false,
        };
        let dst = vmm::phys_win(phys) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, 8);
        }
        true
    });
    if !ok {
        return Err(EIO as i64);
    }
    Ok(())
}

/// syscall 入口钩子（trap_handler 在分发前调用）。
/// 当前进程 trace_mode==1 → 保存快照、进入 stop、唤醒 tracer、自旋让出。
/// 返回 true 表示"本次 syscall 被吞掉"（调用方写 -EINTR 到 rax）。
pub fn ptrace_syscall_enter(frame: *mut TrapFrame) -> bool {
    // 零锁快路径:无任何进程被跟踪(TRACED_PROCS==0)时直接放行。
    // 这个钩子跑在每个 int 0x81(全部系统调用)上,是全系统最高频的
    // PROCS 锁持有点——它与 IRQ0 相撞就是整机死锁的最大窗口;常态下
    // (没人调试)这里一个原子读就返回,窗口彻底消失。
    if crate::process::TRACED_PROCS.load(core::sync::atomic::Ordering::Relaxed) == 0 {
        return false;
    }
    let Some(slot) = super::current_proc_slot() else { return false; };
    let (tracer, want_stop) = {
        let procs = process::table_locked();
        (procs[slot].tracer, procs[slot].trace_mode == 1)
    };
    if tracer == 0 || !want_stop {
        return false;
    }
    // 保存寄存器快照（Linux user_regs_struct 布局）。
    if !frame.is_null() {
        let f = unsafe { &*frame };
        let regs = [
            f.r15, f.r14, f.r13, f.r12, f.rbp, f.rbx, // 0..5
            f.r11, f.r10, f.r9, f.r8, // 6..9
            f.rax, f.rcx, f.rdx, f.rsi, f.rdi, // 10..14
            f.rax, // 15 orig_rax
            f.rip, f.cs, f.rflags, f.rsp, f.ss, // 16..20
            0, 0, 0, 0, 0, 0, // 21..26 fs/gs/ds/es/fs/gs
        ];
        let mut procs = process::table_locked();
        procs[slot].ptrace_regs = regs;
        procs[slot].trace_mode = 2;
        procs[slot].trace_reported = false;
        // 必须先释放进程表锁：wake_thread 内部要重新获取它（自旋锁非重入，
        // 同核持锁再取 = 死锁，整机冻结）。
        drop(procs);
    }
    // 唤醒可能阻塞在 waitpid 的 tracer。
    crate::sched::wake_thread(tracer, 0);
    // 自旋让出：tracer 发 CONT(0)/SYSCALL(1)/DETACH(0) 后恢复。
    loop {
        let mode = process::table_locked()[slot].trace_mode;
        if mode != 2 {
            break;
        }
        sched::yield_current();
    }
    true
}

/// waitpid 集成：检查 pid 是否为目标 ptrace-stop（未报告过）。
/// 返回 Some(pid) 表示命中，调用方以 PTRACE_STOP_STATUS 作为状态。
pub fn ptrace_stop_for_wait(wpid: i32) -> Option<u32> {
    let cur = sched::current_pid();
    let mut procs = process::table_locked();
    let target = procs.iter_mut().find(|p| {
        p.ppid == cur
            && p.trace_mode == 2
            && !p.trace_reported
            && (wpid == -1 || p.pid == wpid as u32)
    });
    match target {
        Some(p) => {
            p.trace_reported = true;
            Some(p.pid)
        }
        None => None,
    }
}
