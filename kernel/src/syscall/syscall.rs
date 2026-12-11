// kernel/src/syscall/syscall.rs：POSIX 系统调用分发器（int 0x80 / syscall-sysret）。
//
// Convention (int 0x80, widened to 64-bit registers):
//   RAX = syscall number
//   RBX, RCX, RDX, RSI, RDI, RBP = arguments 1-6
//   Return: RAX (negative errno on error)
//
// This file contains only the common plumbing:
//   — errno constants
//   — user-memory helpers (copy_from/to_user, copy_user_str)
//   — fd-table helpers (alloc_fd, fd_entry, current_proc_slot)
//   — block_and_restart_syscall
//   — dispatch()
//
// Syscall implementations live in included sub-files:
//   sys_io.rs      — pipe / dup2 / fd-table lifecycle (init_stdio)
//   sys_fs.rs — read/write/open/close/creat/unlink; sys_mm.rs — mmap/munmap/getenv/setenv
//   sys_signal.rs  — kill / sigaction / sigprocmask / sigreturn / deliver_signals
//   sys_proc.rs    — exit / fork / exec / wait / waitpid / getprocs

use crate::idt::TrapFrame;
use crate::{elf, pmm, process, sched, vfs, vmm};
use process::ProcState;
use vfs::{O_APPEND, O_CREAT, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY};
use core::sync::atomic::{AtomicU32, Ordering};

// ABI 编号来自独立 crate（阶段一收敛）；保留 abi 局部名，syscall 模块树
// 内 159+ 处 abi::SYS_* 引用零改动。
pub use abi;

// -----------------------------------------------------------------------
// Current trap frame pointer
// -----------------------------------------------------------------------
fn sys_swapout() -> i64 {
    // 三段式换出：收集/提交各短暂持进程表写门，压缩段不持任何进程表锁。
    vmm::swap_out_pass() as i64
}

fn sys_schedstat(pid: i32) -> u64 {
    /// SSM watchdog 数据源：当前运行线程的 runtime 统计，用于检测 soft lockup。
    if pid <= 0 {
        return 0;
    }
    let pid = pid as u32;
    process::with_process(pid, |p| {
        let mut sum = 0u64;
        for t in p.threads.iter() {
            sum = sum.wrapping_add(t.runtime_ticks);
        }
        sum
    })
    .unwrap_or(0)
}

fn sys_last_sched(pid: i32) -> u64 {
/// SYS_LAST_SCHED(755): init 看门狗活性判定——返回进程所有线程最近一??
/// 被调度器选中的时刻（time::ticks()）的最大值。轻负载服务（tty/sysmgr
/// ??10ms 醒来一次）每次运行不足一 ?tick，runtime_ticks 不推进但
/// last_sched_tick 必推进，看门狗以此判僵死避免误杀。pid<=0 返 ??0??
    if pid <= 0 {
        return 0;
    }
    let pid = pid as u32;
    process::with_process(pid, |p| {
        let mut last = 0u64;
        for t in p.threads.iter() {
            if t.state == process::ThreadState::Free { continue; }
            if t.last_sched_tick > last {
                last = t.last_sched_tick;
            }
        }
        last
    })
    .unwrap_or(0)
}

fn sys_sched_setaffinity(pid: i32, _len: u64, mask_ptr: u64) -> i32 {
/// SYS_SCHED_SETAFFINITY(753)/GETAFFINITY(754): CPU 亲和位码读写。
    // CPU 亲和属于系统调度策略（0005 §12.93）：非 root 直接拒绝。
    if !crate::security::current().is_root() {
        return EPERM;
    }
    let mut buf = [0u8; 8];
    if copy_from_user(mask_ptr, &mut buf).is_err() {
        return EFAULT;
    }
    let mask = u64::from_ne_bytes(buf);
    let mut any = false;
    // 亲和位码按 bit i 表示允许核 i；0 = 不限。跨核迁移按此过滤。
    for c in 0..crate::smp::online_cpus() {
        if (mask >> c) & 1 == 1 {
            any = true;
            break;
        }
    }
    if !any {
        return EINVAL;
    }
    let target = if pid <= 0 { crate::sched::current_pid() } else { pid as u32 };
    let ok = process::with_process(target, |p| {
        if !p.is_alive() {
            return false;
        }
        for t in p.threads.iter_mut() {
            t.affinity = mask;
        }
        true
    })
    .unwrap_or(false);
    if !ok {
        return ESRCH;
    }
    0
}

fn sys_sched_getaffinity(pid: i32, _len: u64, mask_ptr: u64) -> i32 {
    if check_user_ptr(mask_ptr, 8).is_err() {
        return EFAULT;
    }
    let target = if pid <= 0 { crate::sched::current_pid() } else { pid as u32 };
    let mask = process::with_process(target, |p| {
        p.threads.first().map(|t| t.affinity)
    })
    .flatten()
    .unwrap_or(u64::MAX);
    if mask == u64::MAX {
        return ESRCH;
    }
    let out = if mask == 0 {
    // 0 = 不限（默认）；非零按位码限制。
        let mut m = 0u64;
        for c in 0..crate::smp::online_cpus() {
            m |= 1u64 << c;
        }
        m
    } else {
        mask
    };
    if copy_to_user(mask_ptr, &out.to_ne_bytes()).is_err() {
        return EFAULT;
    }
    0
}

fn sys_syslog(kind: i32, buf: u64, len: usize) -> i32 {
    if kind != 3 || len == 0 {
        return EINVAL;
    }
    if check_user_ptr(buf, len as u64).is_err() {
        return EFAULT;
    }
    let mut tmp = [0u8; 512];
    let chunk = len.min(512);
    let n = crate::dmesg::read_all(&mut tmp[..chunk]);
    if n == 0 {
        return 0;
    }
    if copy_to_user(buf, &tmp[..n]).is_err() {
        return EFAULT;
    }
    n as i32
}

/// SYS_DEVMGR_DEVLIST(800): devmgr 设备列表枚举。返回所有已注册 devmgr 设备的
///   [4..) 条目数组，每条 44 字节：name[24] + class u32 + ...
///            + active u32 + slot u32
fn sys_devmgr_devlist(buf: u64, max: u32) -> i32 {
/// `max` = 最大设备数；调用方按此分配缓冲。
    if buf == 0 {
        return EINVAL;
    }
    let max = max as usize;
    let total = 4usize.saturating_add(max.saturating_mul(44));
    if check_user_ptr(buf, total as u64).is_err() {
        return EFAULT;
    }
    let cap = crate::driver::driver_capacity();
    let mut hdr = [0u8; 4];
    hdr.copy_from_slice(&(cap as u32).to_le_bytes());
    if copy_to_user(buf, &hdr).is_err() {
        return EFAULT;
    }
    if max == 0 {
        return 0;
    }
    let count = cap.min(max);
    let entries = crate::driver::driver_snapshot_all();
    let n = entries.len();
    let mut rec = [0u8; 44];
    for i in 0..n.min(count) {
        let e = &entries[i];
        rec[..24].copy_from_slice(&e.name);
        rec[24..28].copy_from_slice(&(e.class as u32).to_le_bytes());
        rec[28..32].copy_from_slice(&(e.state as u32).to_le_bytes());
        rec[32..36].copy_from_slice(&(e.kernel as u32).to_le_bytes());
        rec[36..40].copy_from_slice(&(e.active as u32).to_le_bytes());
        rec[40..44].copy_from_slice(&e.slot.to_le_bytes());
        if copy_to_user(buf + 4 + i as u64 * 44, &rec).is_err() {
            return EFAULT;
        }
    }
    n as i32
}

/// SYS_KMOD_STATUS(812)：返回内核 kmod 装载状态文本。
/// 返回完整文本长度；实际拷贝 min(cap, len)。`buf==0` 时只查询长度。
fn sys_kmod_status(buf: u64, cap: u32) -> i32 {
    let text = crate::kmod::status_text();
    let len = text.len();
    let copy = len.min(cap as usize);
    if copy != 0 {
        if buf == 0 || check_user_ptr(buf, copy as u64).is_err() {
            return EFAULT;
        }
        if copy_to_user(buf, &text.as_bytes()[..copy]).is_err() {
            return EFAULT;
        }
    }
    len as i32
}

fn sys_kmod_load(name_ptr: u64) -> i32 {
    if crate::security::current().euid != crate::security::ROOT_UID {
        return EPERM;
    }
    let mut buf = [0u8; 32];
    let len = match copy_user_str(name_ptr, &mut buf) {
        Ok(len) => len,
        Err(err) => return err,
    };
    let name = match core::str::from_utf8(&buf[..len]) {
        Ok(name) => name,
        Err(_) => return EINVAL,
    };
    match crate::kmod::load_runtime(name) {
        Ok(()) => 0,
        Err(crate::kmod::KmodLoadError::Missing) => ENOENT,
        Err(crate::kmod::KmodLoadError::Exists) => EEXIST,
        Err(crate::kmod::KmodLoadError::BootOnly) => EINVAL,
        Err(crate::kmod::KmodLoadError::Invalid) => EINVAL,
        Err(crate::kmod::KmodLoadError::Io) => EIO,
    }
}

fn sys_kmod_unload(name_ptr: u64) -> i32 {
    if crate::security::current().euid != crate::security::ROOT_UID {
        return EPERM;
    }
    let mut buf = [0u8; 32];
    let len = match copy_user_str(name_ptr, &mut buf) {
        Ok(len) => len,
        Err(err) => return err,
    };
    let name = match core::str::from_utf8(&buf[..len]) {
        Ok(name) => name,
        Err(_) => return EINVAL,
    };
    match crate::kmod::unload_runtime(name) {
        Ok(()) => 0,
        Err(crate::kmod::KmodUnloadError::Missing) => ENOENT,
        Err(crate::kmod::KmodUnloadError::Busy) => EBUSY,
        Err(crate::kmod::KmodUnloadError::Unsupported) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::BootOnly) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::Io) => EIO,
    }
}

fn sys_kmod_bind(name_ptr: u64) -> i32 {
    if crate::security::current().euid != crate::security::ROOT_UID {
        return EPERM;
    }
    let mut buf = [0u8; 32];
    let len = match copy_user_str(name_ptr, &mut buf) { Ok(v) => v, Err(e) => return e };
    let Ok(name) = core::str::from_utf8(&buf[..len]) else { return EINVAL; };
    match crate::kmod::bind_device(name) {
        Ok(()) => 0,
        Err(crate::kmod::KmodLoadError::Missing) => ENOENT,
        Err(crate::kmod::KmodLoadError::Exists) => 0,
        Err(_) => EINVAL,
    }
}

fn sys_kmod_unbind(name_ptr: u64) -> i32 {
    if crate::security::current().euid != crate::security::ROOT_UID {
        return EPERM;
    }
    let mut buf = [0u8; 32];
    let len = match copy_user_str(name_ptr, &mut buf) { Ok(v) => v, Err(e) => return e };
    let Ok(name) = core::str::from_utf8(&buf[..len]) else { return EINVAL; };
    match crate::kmod::unbind_device(name) {
        Ok(()) => 0,
        Err(crate::kmod::KmodUnloadError::Missing) => ENOENT,
        Err(crate::kmod::KmodUnloadError::Busy) => EBUSY,
        Err(crate::kmod::KmodUnloadError::BootOnly) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::Unsupported) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::BootOnly) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::Io) => EIO,
    }
}

fn sys_kmod_reset(name_ptr: u64) -> i32 {
    if crate::security::current().euid != crate::security::ROOT_UID {
        return EPERM;
    }
    let mut buf = [0u8; 32];
    let len = match copy_user_str(name_ptr, &mut buf) { Ok(v) => v, Err(e) => return e };
    let Ok(name) = core::str::from_utf8(&buf[..len]) else { return EINVAL; };
    match crate::kmod::reset_device(name) {
        Ok(()) => 0,
        Err(crate::kmod::KmodUnloadError::Missing) => ENOENT,
        Err(crate::kmod::KmodUnloadError::Busy) => EBUSY,
        Err(crate::kmod::KmodUnloadError::BootOnly) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::Unsupported) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::BootOnly) => EOPNOTSUPP,
        Err(crate::kmod::KmodUnloadError::Io) => EIO,
    }
}

fn sys_devmgr_driver_register(name_ptr: u64, class: u32) -> i32 {/// SYS_DEVMGR_DRIVER_REGISTER(801): 注册用户态 devmgr 驱动，返回 driver id。
    if name_ptr == 0 || check_user_ptr(name_ptr, 24).is_err() {
        return EFAULT;
    }
    let mut name = [0u8; 24];
    if copy_from_user(name_ptr, &mut name).is_err() {
        return EFAULT;
    }
    crate::driver::driver_register_user(&name, class)
}

fn sys_devmgr_heartbeat(slot: usize) -> i32 {
/// SYS_DEVMGR_DRIVER_HEARTBEAT(802): 驱动心跳上报（类似 touch）。
    crate::driver::driver_heartbeat(slot)
}

/// SYS_DEVMGR_EVENTS(804): 取 devmgr 事件队列，非阻塞。
///   [8..12) pid u32
///   [12..16) pad
fn sys_devmgr_events(buf: u64, max: u32) -> i32 {
///   [16..24) ts u64：事件时间戳（ticks）。
    if buf == 0 || max == 0 {
        return 0;
    }
    let max = max as usize;
    let total = max.saturating_mul(24);
    if check_user_ptr(buf, total as u64).is_err() {
        return EFAULT;
    }
    let mut evs = [crate::driver::DevEvent::empty(); crate::driver::EV_CAP];
    let n = crate::driver::driver_events(&mut evs[..max.min(crate::driver::EV_CAP)]);
    let mut rec = [0u8; 24];
    for i in 0..n {
        rec[..4].copy_from_slice(&evs[i].kind.to_le_bytes());
        rec[4..8].copy_from_slice(&evs[i].slot.to_le_bytes());
        rec[8..12].copy_from_slice(&evs[i].pid.to_le_bytes());
        rec[12..16].copy_from_slice(&0u32.to_le_bytes());
        rec[16..24].copy_from_slice(&evs[i].ts.to_le_bytes());
        if copy_to_user(buf + i as u64 * 24, &rec).is_err() {
            return EFAULT;
        }
    }
    n as i32
}

fn sys_devmgr_hb_age(slot: usize) -> i64 {
/// SYS_DEVMGR_HB_AGE(805): 查驱动心跳年龄（最久未心跳的驱动）。
    crate::driver::driver_hb_age(slot)
}

fn sys_devmgr_driver_unregister(slot: usize) -> i32 {
/// SYS_DEVMGR_DRIVER_UNREGISTER(803): 注销 devmgr 驱动。
    crate::driver::driver_unregister(slot)
}

fn sys_devmgr_set_state(slot: usize, state: u32) -> i32 {
/// SYS_DEVMGR_SET_STATE(806): 设置 devmgr 驱动状态。
    let state = match state {
        0 => crate::driver::DriverState::Present,
        1 => crate::driver::DriverState::Bound,
        2 => crate::driver::DriverState::Ready,
        3 => crate::driver::DriverState::Faulted,
        _ => return EINVAL,
    };
    if !crate::driver::driver_owned_by(slot, crate::sched::current_pid()) {
        return EPERM;
    }
    crate::driver::driver_set_state(slot, state);
    0
}

pub fn set_current_trapframe(ptr: u64) {
    crate::percpu::set_current_trapframe(ptr);
}
pub(crate) fn caller_user_rip() -> u64 {
    let fr = crate::percpu::current_trapframe() as *mut TrapFrame;
    if fr.is_null() { 0 } else { unsafe { (*fr).rip } }
}
fn current_trapframe() -> *mut TrapFrame {
    crate::percpu::current_trapframe() as *mut TrapFrame
}

// -----------------------------------------------------------------------
// ERESTART: rewind saved RIP so the syscall is re-executed on next schedule.
// Returns the original syscall number (trap_handler writes it back to rax).
// syscall,rpc 共用入口；service_fs rpc 经此进入内核。
// pub(crate): service_fs rpc 也用本 dispatch；/dev /sys 一等实现。
// 内核态与用户态驱动经此统一分发。
/// Nonzero = svc_wait rewound rip-2 and yielded (idle wakeup path);
/// trap_handler writes rax back to the original syscall number.
///
/// Per-CPU: on SMP two cores can be in the svc_wait replay path
/// simultaneously; a single global atomic would lose one core's
/// syscall number. Each CPU owns its own slot.
static REPLAY_NR: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];

pub(crate) fn take_replay_nr() -> u64 {
    let cpu = crate::percpu::cpu_id() as usize;
    REPLAY_NR[cpu].swap(0, Ordering::Relaxed) as u64
}

/// 本核最近一次 dispatch 里是否**回退过**用户 RIP（阻塞重放）。
///
/// 只有置位时才需要在 trap 出口做"RIP 是否还停在 `syscall` 指令"的检查；
/// 常驻检查要在每个 syscall 上多读一次用户内存（还要拿进程表锁），代价太大。
static REWOUND: [core::sync::atomic::AtomicBool; 64] =
    [const { core::sync::atomic::AtomicBool::new(false) }; 64];

pub(crate) fn note_rewound() {
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu < REWOUND.len() {
        REWOUND[cpu].store(true, Ordering::Relaxed);
    }
}

pub(crate) fn take_rewound() -> bool {
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu < REWOUND.len() {
        REWOUND[cpu].swap(false, Ordering::Relaxed)
    } else {
        false
    }
}

/// 这个用户 RIP 是否停在一条 `syscall` 指令上？
///
/// 用于 trap 出口的安全网（0005 §12.79.A4）：如果某个路径把 RIP 回退到
/// `syscall` 却没有还原（例如记录重放状态时进程表锁被抢），用户态会拿
/// 本次返回值当系统调用号再执行一次（`read` 返回 1 → `SYS_EXIT(0)`）。
/// 出口处发现 RIP 仍在 `syscall` 指令上，就说明这次调用**已经返回了真实
/// 结果**，把 RIP 前移 2 字节即可。
pub(crate) fn is_at_syscall_instruction(rip: u64) -> bool {
    let mut b = [0u8; 2];
    if copy_from_user(rip, &mut b).is_err() {
        return false;
    }
    b[0] == 0x0f && b[1] == 0x05
}

pub(crate) fn set_replay_nr(nr: u32) {
    let cpu = crate::percpu::cpu_id() as usize;
    REPLAY_NR[cpu].store(nr, Ordering::Relaxed);
}

/// 取消"让用户态重放"的意图：把已回退 2 字节的 RIP 还原、清掉本核重放号。
///
/// 用于"在内核里循环重试、最后拿到真实结果并直接返回"的阻塞读路径
/// （`sys_read` 的 Stdin/PortRecv/PtySlave 分支）：它们调过
/// `block_and_restart_syscall` 时 RIP 已被回退，若直接返回数据，用户态会
/// 拿着**返回值**当 syscall 号再执行一次 `syscall`（§12.70 的根因）。
#[allow(dead_code)]
pub(crate) fn cancel_syscall_replay() {
    let fr = current_trapframe();
    if fr.is_null() {
        return;
    }
    unsafe {
        if (*fr).cs != crate::gdt::USER_CODE_SEL as u64 {
            return;
        }
        let rip = (*fr).rip;
        let pid = sched::current_pid();
        let tid = sched::current_tid();
        let mut restore = 0u64;
        // **必须**拿到表锁：旧实现用 `try_with_table`，锁被别的核/IRQ 占着时
        // 直接放弃回滚 → RIP 保持"已回退到 syscall 指令"、rax 却是本次返回值，
        // 用户态把返回值当 syscall 号再执行一次：read 返回 1 → **SYS_EXIT(0)**，
        // shell 在回显一个字符后静默消失（0005 §12.79.A4 的实测现场）。
        // 本函数只在进程上下文调用，且所有调用点都不持表锁，自旋安全。
        crate::process::with_table(|procs| {
            if let Some(t) = procs
                .iter_mut()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
            {
                if rip == t.replay_rip.wrapping_sub(2) {
                    restore = t.replay_rip;
                }
                // 本次 syscall 已经拿到结果：无论是否回退过，重放记录都作废。
                t.replay_rip = 0;
            }
        });
        set_replay_nr(0);
        if restore != 0 {
            (*fr).rip = restore;
        }
        // 回滚已完成：清掉"本核回退过"标记，trap 出口不必再做安全网检查。
        take_rewound();
    }
}

/// 有界等待被信号打断（`block_and_restart_syscall` 返回 EINTR）时，撤掉
/// "重放整条 syscall"的 RIP 回退，把 EINTR 交回用户态。
///
/// 读路径在核内用"睡 100ms → 重试"实现阻塞；若把 EINTR 当普通失败直接
/// `continue`，read 会被无限重启：用户态永远拿不到 EINTR，也就永远没机会
/// 执行信号 trap 动作（现场：`kill -USR1 $$` 的 `GOT-USR1` 要等到下一次
/// 按键才出现，`shscript` 偶发缺失）。
pub(crate) fn interrupted_restart(r: i32) -> Option<i32> {
    if r == EINTR {
        cancel_syscall_replay();
        Some(EINTR)
    } else {
        None
    }
}

pub(crate) fn block_and_restart_syscall() -> i32 {
    let fr = current_trapframe();
    let nr = if !fr.is_null() && unsafe { (*fr).cs } == crate::gdt::USER_CODE_SEL as u64 {
        // **只重写真正的 ring-3 帧**。current_trapframe 是 per-CPU 缓存，
        // 即使调度器已把它换成当前线程的帧，内核态帧（cs=0x08）里的
        // rip 也是内核返回地址——对它做 `rip -= 2` 就是把一个栈上的
        // 返回地址改成野值（现场：ret 弹到镜像外几 GB 的纳秒量级地址）。
        //
        // **幂等**：同一次派发里可能有多次重放（read/poll 有界等待循环）。
        // 每次都减 2 会让第二、三次落到 `syscall` 指令中间——现场 login
        // RIP=syscall-2 执行 `00 00`（add [rax],al，rax=3）→ CR2=3 →
        // SIGSEGV。这里按帧记录：rip 已经是 `replay_rip-2` 就不再减。
        let rip = unsafe { (*fr).rip };
        let pid = sched::current_pid();
        let tid = sched::current_tid();
        let mut dec = true;
        // **必须**记下"回退前的 rip"，否则 `cancel_syscall_replay()` 无法还原。
        // 旧实现只试一次 `try_with_table`：唤醒方（tty 写 → wake_port_waiters）
        // 正持着进程表锁时直接失败，于是 **rip 被回退但没人记录** —— 之后
        // 拿到数据、cancel 找不到记录，用户态把返回值 1 当 syscall 号重放，
        // 就是 `SYS_EXIT(0)`（0005 §12.79.A4 的实测现场）。
        // 这里的临界区极短，有限自旋几乎必然成功；实在拿不到就**不回退**
        // （宁可这一次返回一个可疑长度，也不能回退后无法还原）。
        let mut recorded = false;
        for _ in 0..200_000u32 {
            let got = crate::process::try_with_table(|procs| {
                if let Some(t) = procs
                    .iter_mut()
                    .find(|p| p.pid == pid)
                    .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
                {
                    if rip == t.replay_rip.wrapping_sub(2) {
                        dec = false;
                    } else {
                        t.replay_rip = rip;
                    }
                    true
                } else {
                    false
                }
            });
            match got {
                Some(true) => {
                    recorded = true;
                    break;
                }
                // 线程不在表里：没有可记录的地方，绝不回退。
                Some(false) => break,
                None => core::hint::spin_loop(),
            }
        }
        if !recorded {
            dec = false;
            {
                static ND: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if ND.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                    crate::diag::emit(crate::diag::Domain::Sched, 31, pid as u64, tid as u64, 0);
                }
            }
        }
        unsafe {
            if dec {
                (*fr).rip = rip.wrapping_sub(2);
                // 记下"本核这次 dispatch 回退过 RIP"，trap 出口据此决定是否
                // 需要做安全网检查（见 idt_entry 的 0x81 分支）。
                note_rewound();
            }
            (*fr).rax as i32
        }
    } else {
        0
    };
    // **必须**登记重放号：`rip` 已经回退到 `syscall` 指令，trap 出口会用
    // `take_replay_nr()` 覆写 rax（idt_entry `f.rax = if rp != 0 { rp } else { ret }`）。
    // 少了这一步，rax 就是本次 syscall 的**返回值**，用户态把返回值当 syscall
    // 号再执行一次 `syscall`：
    //   * 阻塞 `read()` 拿到 1 字节 → rax=1 = **SYS_EXIT**，rdi=0（fd）→ 进程以
    //     exit(0) 静默消失（现场：login/shell 打一半命令就"正常退出"，服务被
    //     sysmgr 重启，测试表现为提示符永不出现）；
    //   * 返回 0 → syscall 0；返回 pid/长度 → 又跑一次不相干的 syscall。
    // `set_replay_nr` 原本就为此存在，但一直没有调用点（0005 §12.70）。
    // 记录阻塞 syscall 号（stuck dump 用；§12.74）。
    {
        let pid = sched::current_pid();
        let tid = sched::current_tid();
        let _ = crate::process::try_with_table(|procs| {
            if let Some(t) = procs
                .iter_mut()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
            {
                t.block_nr = nr as u64;
            }
        });
    }
    // **不登记重放号**（§12.70/§12.71 的实测结论）：`REPLAY_NR` 是 per-CPU
    // 的，而 service_fs 的 RPC 会在同一个 trap 里嵌套 `dispatch()`，内层
    // 一旦设置/清零就会覆盖外层（用户态随后重放成**另一个** syscall）。
    // 实测：打开后 `stdhello` 连续两次"登录后串口静默 30 s"。
    // 真正需要重放的"内核里循环等结果"路径由 `cancel_syscall_replay()`
    // 撤回（见 sys_read），其余 return-style 路径本来 `ret == nr`，无差别。
    sched::yield_current();
    if sys_signal::has_pending_unignored() {
    // 参数解码与权限检查在此统一进行。
        return EINTR;
    }
    nr
}

// -----------------------------------------------------------------------
// Errno constants
// -----------------------------------------------------------------------
pub const EPERM: i32 = -1;
pub const ENOENT: i32 = -2;
pub const ESRCH: i32 = -3;
pub const EINTR: i32 = -4;
pub const EIO: i32 = -5;
pub const EBADF: i32 = -9;
pub const ECHILD: i32 = -10;
pub const EAGAIN: i32 = -11;
pub const E2BIG: i32 = -7;
pub const ENOMEM: i32 = -12;
pub const EFAULT: i32 = -14;
pub const EACCES: i32 = -13;
pub const EEXIST: i32 = -17;
pub const EXDEV: i32 = -18;
pub const ENODEV: i32 = -19;
pub const EINVAL: i32 = -22;
pub const ENOTDIR: i32 = -20;
pub const EISDIR: i32 = -21;
pub const EMFILE: i32 = -24;
pub const ENOTTY: i32 = -25;
pub const EFBIG: i32 = -27;
pub const ENOSPC: i32 = -28;
pub const EROFS: i32 = -30;
pub const EBUSY: i32 = -16;
pub const EPIPE: i32 = -32;
pub const ENAMETOOLONG: i32 = -36;
pub const ENOSYS: i32 = -38;

/// 诊断：返回 ENOSYS 的次数与最近一次的系统调用号。
pub static ENOSYS_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static ENOSYS_LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub const ENOTEMPTY: i32 = -39;
pub const ELOOP: i32 = -40;
pub const EMSGSIZE: i32 = -90;
// socket 族(POSIX errno 值)
pub const EOPNOTSUPP: i32 = -95;
pub const EDESTADDRREQ: i32 = -89;
pub const EAFNOSUPPORT: i32 = -97;
pub const EADDRINUSE: i32 = -98;
pub const EADDRNOTAVAIL: i32 = -99;
pub const EISCONN: i32 = -106;
pub const ENOTCONN: i32 = -107;
pub const ECONNREFUSED: i32 = -111;
pub const ENETUNREACH: i32 = -101;
pub const ETIMEDOUT: i32 = -110;

// -----------------------------------------------------------------------
// Per-process capability table — types live in process.rs
// -----------------------------------------------------------------------
use process::{CapEntry, CapObject};

fn proc_slot_for_pid(pid: u32) -> Option<usize> {
    process::slot_of(pid)
}

/// 当前进程在进程表中的槽位。
///
/// 存量修复:此前 pid 不在进程表内时**静默回退到 slot 0**(空闲进程)——
/// 之后每一次 `procs[slot]` 访问都打到空闲进程身上(改它的 fd 表、信号
/// 掩码、环境块、cap 表……)。现在返回 `None`,由调用方按 ESRCH 失败返回,
/// 不再误伤空闲进程。
pub(crate) fn current_proc_slot() -> Option<usize> {
    // fd 分配：在当前进程的 caps 表中找一个空位。
    let pid = sched::current_pid();
    // 返回 fd（表索引）；满则扩容。
    if let Some((cpid, slot)) = crate::percpu::cached_proc_slot() {
        if cpid == pid {
            return Some(slot);
        }
    }
    let slot = proc_slot_for_pid(pid)?;
    crate::percpu::set_cached_proc_slot(pid, slot);
    Some(slot)
}

/// fd 表上限(存量修复:此前无上限——dup2 任意大 newfd 一次性扩容数十 MB
/// fd 表,普通用户可反复调用耗尽内核内存;且 set_fd_entry 扩容失败时静默
/// 跳过,dup2 返回假成功)。
pub const FD_LIMIT: usize = 4096;

pub(crate) fn alloc_fd(slot: usize) -> Option<usize> {
    process::with_slot(slot, |p| {
        let max = p.sandbox.max_fds;
        if max != 0 {
            // max_fds counts additional descriptors, excluding stdio (0/1/2).
            let used = p.caps.iter().skip(3).filter(|e| !e.is_free()).count();
            if used >= max as usize {
                return None;
            }
        }
        let nofile = {
            let limit = p.rlimits[abi::resource::RLIMIT_NOFILE as usize].cur;
            if limit == abi::resource::RLIM_INFINITY {
                FD_LIMIT
            } else {
                (limit as usize).min(FD_LIMIT)
            }
        };
        let scan = p.caps.len().min(nofile);
        if let Some(i) = p.caps[3.min(scan)..scan]
            .iter()
            .position(|e| e.is_free())
            .map(|i| i + 3.min(scan))
        {
            return Some(i);
        }
        if p.caps.len() >= nofile {
            return None;
        }
        p.caps.try_reserve(1).ok()?;
        p.caps.push(CapEntry::free());
        Some(p.caps.len() - 1)
    })?
}

fn fd_entry(slot: usize, fd: usize) -> CapEntry {
    process::with_slot(slot, |p| {
        p.caps
            .get(fd)
            .cloned()
            .unwrap_or_else(CapEntry::free)
    })
    .unwrap_or_else(CapEntry::free)
}

/// fd 级 exec-关闭位（CAP_CLOEXEC）。对任意 cap 类型统一生效。
fn fd_set_cloexec_bit(slot: usize, fd: usize, on: bool) {
    let _ = process::with_slot(slot, |p| {
        if let Some(e) = p.caps.get_mut(fd) {
            e.set_cloexec(on);
        }
    });
}

/// fd 表项安装。返回 false = 扩容失败(条目**未**安装)——调用方必须据此
/// 报错,不能返回一个从未安装的 fd(存量修复:此前扩容失败时静默跳过,
/// dup2/F_DUPFD 仍返回 newfd,调用方拿到幽灵描述符)。
fn set_fd_entry(slot: usize, fd: usize, entry: CapEntry) -> bool {
    process::with_slot(slot, |p| {
        let len = p.caps.len();
        if fd >= len {
            if p.caps.try_reserve(fd + 1 - len).is_err() {
                return false;
            }
            p.caps.resize_with(fd + 1, CapEntry::free);
        }
        match p.caps.get_mut(fd) {
            Some(dst) => {
                *dst = entry;
                true
            }
            None => false,
        }
    })
    .unwrap_or(false)
}

fn pop_escape_byte(slot: usize) -> Option<u8> {
    process::with_slot(slot, |p| p.esc.pop())?
}

fn set_escape_bytes(slot: usize, bytes: &[u8]) {
    let _ = process::with_slot(slot, |p| p.esc.fill(bytes));
}

// -----------------------------------------------------------------------
// User-space memory access helpers
// -----------------------------------------------------------------------
pub(super) fn check_user_ptr(ptr: u64, len: u64) -> Result<(), i32> {
    if ptr < vmm::USER_BASE || ptr >= vmm::USER_MAX {
        return Err(EFAULT);
    }
    if len > 0 && ptr.checked_add(len).map_or(true, |end| end > vmm::USER_MAX) {
        return Err(EFAULT);
    }
    Ok(())
}

/// 从用户空间拷贝字符串到内核缓冲。
/// 1) 先探查用户页表，确认源地址已映射且可读；
///    再按页边界逐段拷贝，避免越界写内核。
fn resolve_user_phys(
// 3) 最后返回进程槽 + 惰性分配。
    cr3_pd: &vmm::UserPageDir,
    proc_pd: &vmm::UserPageDir,
    vmas: &[vmm::Vma],
    virt: u64,
) -> Option<crate::pmm::PhysAddr> {
    if let Some(p) = vmm::translate(cr3_pd, virt) {
        return Some(p);
    }
    if let Some(p) = try_swap_in(cr3_pd, vmas, virt) {
        return Some(p);
    }
    if let Some(p) = vmm::translate(proc_pd, virt) {
        return Some(p);
    }
    if let Some(p) = try_swap_in(proc_pd, vmas, virt) {
        return Some(p);
    }
    if vmm::lazy_alloc_user_page(proc_pd, vmas, virt, false) {
        return vmm::translate(proc_pd, virt);
    }
    None
}

fn try_swap_in(pd: &vmm::UserPageDir, vmas: &[vmm::Vma], virt: u64) -> Option<crate::pmm::PhysAddr> {
    if pd.phys == 0 {
        return None;
    }
    let raw = unsafe {
        let p = vmm::leaf_pte_ptr(pd.phys, virt)?;
        *p
    };
    if raw & vmm::PTE_SWAPPED == 0 {
        return None;
    }
    let vma = vmm::vma_find(vmas, virt)?;
    let writable = vma.writable();
    let exec = vma.prot & vmm::VMA_EXEC != 0;
    if vmm::swap_in(pd, virt, raw, writable, exec) {
        vmm::translate(pd, virt)
    } else {
        None
    }
}

/// L1（架构审阅 C1 / P0-3）：用户拷贝不再在**整个循环**里持有 `PROCS`。
///
/// 旧实现从第一页到最后一页一直持着全局进程表锁，而 syscall 入口又清着 IF，
/// 所以一次 8MB 的 blit 会把整机（含其它核）堵在「全局锁 + 不可抢占」里。
/// 现在锁只覆盖「一页的地址解析」（translate / swap-in / 惰性分配），
/// 页内的 `copy_nonoverlapping` 在锁外完成。
///
/// 为什么不做「整段一次快照」：快照会让并发 `munmap` 之后的页解析看到过期
/// VMA，进而在已解除映射的地址上重新分配页（复活映射 + 泄漏帧）。逐页重新
/// 取锁保证每一页看到的 VMA 表都是当前的。
fn with_user_space<R>(pid: u32, f: impl FnOnce(&vmm::UserPageDir, &[vmm::Vma]) -> R) -> Option<R> {
    process::with_process(pid, |proc| f(&proc.page_dir, &proc.vmas))
}

/// 用户拷贝的物理帧钉住：解析地址时在进程读锁内加引用，拷贝完再释放。
///
/// 只加用户页（refcount>0）。MMIO 等不可钉住的帧返回 false，调用方做
/// 尽力拷贝但不 dec —— 否则会把别人的帧误释放。
fn pin_user_frame(phys: crate::pmm::PhysAddr) -> bool {
    crate::pmm::try_inc_refcount(phys)
}

fn unpin_user_frame(phys: crate::pmm::PhysAddr) {
    if crate::pmm::dec_refcount(phys) == 0 {
        crate::pmm::free_frame(phys);
    }
}

fn copy_user_str(virt: u64, out: &mut [u8]) -> Result<usize, i32> {
    if virt < vmm::USER_BASE || virt >= vmm::USER_MAX {
        return Err(EFAULT);
    }
    let pid = sched::current_pid();
    // V8：不再持进程表锁跨用户拷贝。逐页解析（锁内只做页表走查），
    // 页内整块拷贝在锁外完成。
    let cur_cr3: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cur_cr3); }
    let cr3_pd = vmm::UserPageDir { phys: (cur_cr3 & !0xFFF) as u64, pcid: 0 };
    let mut done = 0usize;
    while done < out.len() {
        let va = match virt.checked_add(done as u64) {
            Some(v) => v,
            None => return Err(EFAULT),
        };
        if va < vmm::USER_BASE || va >= vmm::USER_MAX {
            return Err(EINVAL);
        }
        // 引用必须在进程读锁内加：锁外 `munmap` 可以先摘 PTE、归还帧，
        // 之后再 inc 就来不及了。
        let (phys, pinned) = match with_user_space(pid, |pd, vmas| {
            resolve_user_phys(&cr3_pd, pd, vmas, va).map(|p| (p, pin_user_frame(p)))
        }) {
            Some(Some(v)) => v,
            _ => return Err(EFAULT),
        };
        let page_off = (va & 0xFFF) as usize;
        let chunk = (out.len() - done).min(0x1000 - page_off);
        let mut found = None;
        unsafe {
            let src = vmm::phys_win(phys) as *const u8;
            for k in 0..chunk {
                let ch = *src.add(k);
                out[done + k] = ch;
                if ch == 0 {
                    found = Some(done + k);
                    break;
                }
            }
        }
        if pinned {
            unpin_user_frame(phys);
        }
        if let Some(n) = found {
            return Ok(n);
        }
        done += chunk;
    }
    Err(EINVAL)
}

fn copy_from_user(virt: u64, out: &mut [u8]) -> Result<usize, i32> {
    check_user_ptr(virt, out.len() as u64)?;
    let pid = sched::current_pid();
    let cur_cr3: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cur_cr3); }
    let cr3_pd = vmm::UserPageDir { phys: (cur_cr3 & !0xFFF) as u64, pcid: 0 };
    // 按页解析 + 页内整块拷贝:resolve_user_phys 每次都是完整 4 级页表
    // 走查 + CR3 切换,逐字节调用会让 128KB 的 blit 带宽变成 13 万次走查
    // (TCG 下数分钟级"假死")。走查次数 = 页数,与 write_user 同构。
    let mut done = 0usize;
    while done < out.len() {
        let va = match virt.checked_add(done as u64) {
            Some(v) => v,
            None => return Err(EFAULT),
        };
        // L1：锁只覆盖这一页的解析，页内拷贝不持 PROCS。
        let (phys, pinned) = match with_user_space(pid, |pd, vmas| {
            resolve_user_phys(&cr3_pd, pd, vmas, va).map(|p| (p, pin_user_frame(p)))
        }) {
            Some(Some(v)) => v,
            _ => return Err(EFAULT),
        };
        let page_off = (va & 0xFFF) as usize;
        let chunk = (out.len() - done).min(0x1000 - page_off);
        unsafe {
            // phys_win 高端别名在任意 CR3 下有效;整块拷贝替代逐字节循环
            // (8MB 的 FB blit 逐字节 = 200 万次循环,TCG 下秒级)。
            let src = vmm::phys_win(phys) as *const u8;
            core::ptr::copy_nonoverlapping(src, out[done..].as_mut_ptr(), chunk);
        }
        if pinned {
            unpin_user_frame(phys);
        }
        done += chunk;
    }
    Ok(out.len())
}

fn copy_to_user(virt: u64, src: &[u8]) -> Result<(), i32> {
    check_user_ptr(virt, src.len() as u64)?;
    let pid = sched::current_pid();
    // L1：逐页解析（短临界区）+ 写前 COW 检查；每页在锁内钉住物理帧，
    // 锁外写 phys_win。这样并发 munmap 不能在解析与写入之间把帧还给 PMM。
    let cur_cr3: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cur_cr3); }
    let cr3_pd = vmm::UserPageDir { phys: (cur_cr3 & !0xFFF) as u64, pcid: 0 };
    let mut done = 0usize;
    while done < src.len() {
        let va = match virt.checked_add(done as u64) {
            Some(v) => v,
            None => return Err(EFAULT),
        };
        if va < vmm::USER_BASE || va >= vmm::USER_MAX {
            return Err(EFAULT);
        }
        let (phys, pinned) = match with_user_space(pid, |pd, vmas| {
            if !vmm::ensure_user_writable(pd, vmas, va) {
                return None;
            }
            resolve_user_phys(&cr3_pd, pd, vmas, va).map(|p| (p, pin_user_frame(p)))
        }) {
            Some(Some(v)) => v,
            _ => return Err(EFAULT),
        };
        let page_off = (va & 0xFFF) as usize;
        let chunk = (src.len() - done).min(0x1000 - page_off);
        unsafe {
            let dst = vmm::phys_win(phys) as *mut u8;
            core::ptr::copy_nonoverlapping(src[done..].as_ptr(), dst, chunk);
        }
        if pinned {
            unpin_user_frame(phys);
        }
        done += chunk;
    }
    Ok(())
}

fn str_from_buf(buf: &[u8]) -> &str {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

// -----------------------------------------------------------------------
// Sub-modules — each has its own namespace; pub use re-exports the public
// items that external callers (idt.rs) need via `crate::syscall::`.
// -----------------------------------------------------------------------
mod sys_fs;
mod sys_io;
mod sys_ioq;
mod sys_ipc;
mod sys_memlock;
pub(crate) mod sys_mm;
mod sys_pgrp;
mod sys_input;
mod sys_resource;
mod sys_security;
pub(crate) mod sys_session;
mod sys_poll;
mod sys_ptrace;
mod sys_proc;
mod sys_signal;
mod sys_socket;
pub(crate) mod sys_time;
pub(crate) mod sys_udrv;

pub use sys_io::{flush_input_wakes, free_fds, init_stdio, wake_input_waiters};
pub use sys_ptrace::{ptrace_stop_for_wait, ptrace_syscall_enter};
pub use sys_signal::deliver_signals;

use sys_fs::{
    sys_access, sys_chmod, sys_faccessat, sys_fchmodat, sys_fchownat, sys_fstat_meta,
    sys_fstatat, sys_ftruncate, sys_link, sys_lseek,
    sys_mkdirat, sys_readlink, sys_renameat, sys_stat_meta, sys_statx, sys_fstatx, sys_fstatatx,
    sys_symlink, sys_umask, sys_unlinkat,
    sys_fs_mkfs, sys_vol_mount, sys_vol_name, sys_vol_scan, sys_vol_umount,
    sys_mount, sys_umount,
};
use sys_fs::{
    sys_chdir, sys_close, sys_close_range, sys_creat, sys_fchdir, sys_fstat, sys_getcwd, sys_getdents, sys_mkdir,
    sys_console_write, sys_fb_info, sys_mknod, sys_open, sys_openat, sys_pty_alloc,
    sys_pty_open_slave, sys_pty_query, sys_read, sys_rename, sys_rmdir, sys_rtc_read,
    sys_stat, sys_unlink, sys_write,
};
use sys_ipc::{
    sys_cap_close, sys_cap_clone, sys_cap_clone_rights, sys_cap_get_type, sys_ns_create, sys_ns_list, sys_ns_lookup,
    sys_ns_list_ex, sys_ns_lookup_in, sys_ns_register, sys_ns_register_named, sys_ns_set_info, sys_ns_unregister, sys_ns_watch,
    sys_port_accept, sys_port_create, sys_port_create_ex, sys_port_peer, sys_port_poll,
    sys_port_recv, sys_port_recv_timeout, sys_port_send, sys_port_send_ex, sys_port_setopt, sys_port_tryrecv, sys_shm_create,
    sys_shm_create_ex, sys_shm_get_attrs, sys_shm_get_attrs_ex, sys_shm_map, sys_shm_open,
    sys_shm_resize, sys_shm_unlink, sys_shm_unmap, sys_sig_create, sys_sig_post,
    sys_sig_trywait, sys_sig_wait, sys_sem_open, sys_sem_unlink, sys_sig_value,
    sys_mq_open, sys_mq_send, sys_mq_recv, sys_mq_notify, sys_mq_unlink, sys_mq_getattr, sys_mq_timedsend,
    sys_sig_wait_to,
};
use sys_io::{
    sys_dup, sys_dup2, sys_pipe, sys_pointer_poll,
};
use sys_input::sys_input_byte_pop;
use sys_ioq::sys_ioq_submit;
use sys_memlock::{sys_mlock, sys_mlockall, sys_munlock, sys_munlockall};
use sys_mm::{
    sys_brk, sys_devmgr_shm_create, sys_devmgr_shm_attach, sys_devmgr_shm_lookup, sys_getenv, sys_mmap, sys_mprotect, sys_munmap, sys_msync, sys_rtld_map_library_page,
    sys_rtld_map_library_pages, sys_rtld_map_shared_image_page, sys_rtld_map_shared_image_pages,
    sys_setenv, sys_svc_query, sys_svc_register, sys_unsetenv,
};
use sys_poll::{sys_ioctl, sys_poll, sys_pselect, sys_select};
use sys_resource::{sys_getrlimit, sys_prlimit64};
use sys_security::{
    sys_audit_open, sys_audit_read, sys_audit_set_filter, sys_cap_grant, sys_cap_query,
    sys_cap_restrict, sys_cap_revoke, sys_cred_get, sys_getrandom, sys_privilege_drop,
    sys_sandbox_create, sys_sandbox_enter, sys_sandbox_query, sys_sandbox_set_policy,
};
use sys_pgrp::{
    sys_getpgid, sys_getpgrp, sys_getsid, sys_setpgid, sys_setsid, sys_tcgetpgrp, sys_tcsetpgrp,
};
use sys_ptrace::sys_ptrace;
use sys_proc::{
    sys_arch_prctl, sys_clone, sys_exec, sys_exit, sys_fork, sys_getgroups, sys_getprocs, sys_spawn,
    sys_kstat, sys_slabstat, sys_proc_env, sys_proc_info,
    sys_getresgid, sys_getresuid, sys_rtld_enter,
    sys_rtld_register_fini, sys_rtld_register_tls, sys_rtld_rollback_tls,
    sys_rtld_epoch, sys_rtld_tls_module_offset, sys_rtld_unregister_tls,
    sys_sched_getparam, sys_sched_getscheduler, sys_sched_setparam, sys_sched_setscheduler,
    sys_setegid, sys_seteuid, sys_setgid, sys_setgroups, sys_setregid, sys_setresgid,
    sys_setresuid, sys_setreuid, sys_setuid, sys_system_write, sys_thread_exit, sys_wait,
    sys_waitpid, sys_sysconf, sys_set_tid_address,
};
use sys_signal::{sys_kill, sys_sigaction, sys_sigaction_ex, sys_sigaltstack, sys_sigevent, sys_sigprocmask, sys_sigqueue, sys_sigrestorer, sys_sigreturn, sys_sigsuspend_hit};
use sys_time::{sys_clock_gettime, sys_clock_nanosleep, sys_nanosleep, sys_time_diag, sys_timerfd_create, sys_timerfd_gettime, sys_timerfd_settime};

// -----------------------------------------------------------------------
// Main dispatcher
// -----------------------------------------------------------------------
// -----------------------------------------------------------------------
// 系统调用看门狗
//
// 两个登录失败的形态（0005 §12.10）都表现为"某个系统调用永久挂住"：
//   * sysmgr 的 `access("/State/.bootready")` / `nanosleep` 循环再不前进，
//     连 60 s fail-open 告警都没打；
//   * 提示符出现后按键无人消费（tty read 挂住）。
// 挂住的核 IF=0，自己的定时器进不来，所以由**其它核**的 tick 检查并打印。
//
// 记录的是"当前正在内核里执行的 syscall"；走 block_and_restart 阻塞的
// syscall 会在 pick_next 之前被清掉（它已经交出了 CPU，不算挂住），唤醒后
// 重放时会重新登记。
// -----------------------------------------------------------------------
const WATCH_STUCK_TICKS: u64 = 300; // 3 s @100 Hz
const WATCH_MAX_CPUS: usize = crate::gdt::MAX_CPUS;

static W_NR: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];
static W_PID: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];
static W_RIP: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];
static W_START: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];
static W_REPORTED: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];

#[inline]
pub fn watch_enter(nr: u64, rip: u64) {
    let c = crate::percpu::cpu_id() as usize;
    if c >= WATCH_MAX_CPUS {
        return;
    }
    W_PID[c].store(crate::sched::current_pid() as u64, core::sync::atomic::Ordering::Relaxed);
    W_RIP[c].store(rip, core::sync::atomic::Ordering::Relaxed);
    W_START[c].store(crate::time::ticks(), core::sync::atomic::Ordering::Relaxed);
    W_NR[c].store(nr + 1, core::sync::atomic::Ordering::Release);
}

#[inline]
pub fn watch_leave() {
    let c = crate::percpu::cpu_id() as usize;
    if c < WATCH_MAX_CPUS {
        W_NR[c].store(0, core::sync::atomic::Ordering::Release);
    }
}

/// 由定时器调用：检查其它核上是否有 syscall 超时未返回。
pub fn watchdog_check(my_cpu: u32) {
    let now = crate::time::ticks();
    for c in 0..WATCH_MAX_CPUS {
        if c as u32 == my_cpu {
            continue;
        }
        if W_NR[c].load(core::sync::atomic::Ordering::Acquire) == 0 {
            continue;
        }
        let start = W_START[c].load(core::sync::atomic::Ordering::Relaxed);
        if now.saturating_sub(start) < WATCH_STUCK_TICKS {
            continue;
        }
        // 同一次调用只报一次（start 变了才会再报）。
        if W_REPORTED[c].load(core::sync::atomic::Ordering::Relaxed) == start {
            continue;
        }
        W_REPORTED[c].store(start, core::sync::atomic::Ordering::Relaxed);
        // 真实取证（规约通道）：某核 syscall >3s 未返回。sched 的 soft-lockup
        // 看门狗只捕获 tick 停滞（IF 被关），捕获不到 IF 仍开、syscall 自旋
        // 的形态——后者只有本扫描能发现，故保留单行 dmesg 上报。
        crate::dmesg::log(crate::dmesg::LOG_WARN, "syscall: stuck (>3s no return)");
        // dmesg 不直接上串口，卡死现场会彻底静默。这里同时发一条结构化事件
        //（0005 §12.64）：a=cpu|pid、b=系统调用号（W_NR 存的是 nr+1）、
        // c=进入 syscall 时的用户 RIP —— 偶发挂起时可直接看出卡在哪个调用。
        crate::diag::emit(
            crate::diag::Domain::Sched,
            3,
            (((c as u64) << 32) | W_PID[c].load(core::sync::atomic::Ordering::Relaxed) & 0xffff_ffff),
            W_NR[c].load(core::sync::atomic::Ordering::Relaxed).saturating_sub(1),
            W_RIP[c].load(core::sync::atomic::Ordering::Relaxed),
        );
    }
    // 静默核自愈（0005 §12.88）：AP 的 LAPIC one-shot 一旦卡在 ISR 里，
    // 该核就再也不进 tick，它名下的定时唤醒（sleep / poll / svc_wait 重放）
    // 全部停摆——现场表现为 `/proc/meminfo` 读回 EIO（svc_wait 2 s 超时）、
    // 命令回显后没有输出、forktest 的 `MemFree -> 0`。
    // IPI 向量 0xF0 优先级高于 40，能穿透卡住的 ISR：每 500 ms 给静默核补
    // 一发，handler 里 `ap_timer_heal()` 自愈 + 重臂。
    {
        static LAST_HEAL: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
            [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];
        const SILENT_IPI_TICKS: u64 = 50;
        for c in 0..WATCH_MAX_CPUS {
            if c as u32 == my_cpu {
                continue;
            }
            let lt = crate::sched::LAST_TICK[c].load(core::sync::atomic::Ordering::Relaxed);
            if lt == 0 || now.saturating_sub(lt) < SILENT_IPI_TICKS {
                continue;
            }
            let prev = LAST_HEAL[c].load(core::sync::atomic::Ordering::Relaxed);
            if prev != 0 && now.saturating_sub(prev) < SILENT_IPI_TICKS {
                continue;
            }
            LAST_HEAL[c].store(now, core::sync::atomic::Ordering::Relaxed);
            crate::apic::send_ipi(c as u8);
        }
    }
    // CPU 静默检测：某核超过 3 s 没进定时器 → 打印它最后一条 trap。
    // 这正是登录/启动卡死的形态：BSP 的 tick 停了，AP 还活着。
    static SILENT_REPORTED: [core::sync::atomic::AtomicU64; WATCH_MAX_CPUS] =
        [const { core::sync::atomic::AtomicU64::new(0) }; WATCH_MAX_CPUS];
    for c in 0..WATCH_MAX_CPUS {
        if c as u32 == my_cpu {
            continue;
        }
        let lt = crate::sched::LAST_TICK[c].load(core::sync::atomic::Ordering::Relaxed);
        if lt == 0 {
            continue; // 该核还没上线/还没进过一次 tick
        }
        if now.saturating_sub(lt) < WATCH_STUCK_TICKS {
            continue;
        }
        if SILENT_REPORTED[c].load(core::sync::atomic::Ordering::Relaxed) == lt {
            continue;
        }
        SILENT_REPORTED[c].store(lt, core::sync::atomic::Ordering::Relaxed);
        // 静默核取证走结构化 diag（规约通道）；不再额外 serial_hex_line 重复。
        crate::diag::emit(
            crate::diag::Domain::Sched,
            0x0002,
            c as u64,
            crate::idt::LAST_TRAP_INT[c].load(core::sync::atomic::Ordering::Relaxed),
            crate::idt::LAST_TRAP_RIP[c].load(core::sync::atomic::Ordering::Relaxed),
        );
    }
}

pub fn dispatch(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    let t0 = crate::prof::syscall_enter(nr);
    let r = dispatch_inner(nr, a, b, c, d, e, f);
    crate::prof::syscall_exit(nr, t0);
    r
}

fn dispatch_inner(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    // 号空间是 u32（见 shared/abi）。寄存器里的高位若是脏值，绝不能截断后
    // 命中一个合法号：先判越界，再进入表分发。
    if nr > u32::MAX as u64 {
        return (ENOSYS as i64) as u64;
    }
    // 64 位返回值调用：下面的 `ret` 是 i32（历史 errno 通道），brk 的
    // program break / set_tid_address 的 tid 必须按完整 64 位原样返回。
    if nr == abi::SYS_BRK as u64 {
        return sys_brk(a) as u64;
    }
    if nr == abi::SYS_SYSCONF as u64 {
        return sys_sysconf(a as i32) as i64 as u64;
    }
    if nr == abi::SYS_SET_TID_ADDRESS as u64 {
        return sys_set_tid_address(a) as i64 as u64;
    }
    if nr == abi::SYS_SIGPROCMASK as u64 {
        // 64 位位图（标准 + 实时信号）也必须走完整返回通道。
        return sys_sigprocmask(a as u32, b) as u64;
    }

    crate::prof::syscall_hit(nr);
    crate::prof::syscall_ring(nr, a);
    // FPM 收尾：进程退出后 refcount 归零的 PendingUninstall 条目由 fpmd 删除。
    if (abi::SYS_BUNDLE_PREPARE..=abi::SYS_BUNDLE_INSTALL_SYSTEM_INDEX).contains(&(nr as u32)) {
        crate::bundle::syscalls::reap_flush();
    }

    // Sandbox enforcement is checked only for security-sensitive calls so the
    // ordinary read/write path does not take the process-table lock twice.
    if sys_security::maybe_sensitive(nr) {
        let sb = crate::security::sandbox_flags();
        if sb != 0 {
            if let Some(err) = sys_security::gate(sb, nr, b, c) {
                return (err as i64) as u64;
            }
        }
    }

    if nr == abi::SYS_MMAP as u64 {
        return sys_mmap(a, b, c as u32, d as u32, e, f) as u64;
    }
    if nr == abi::SYS_PTRACE as u64 {
        return sys_ptrace(a, b, c, d) as u64;
    }
    if nr == abi::SYS_LSEEK as u64 {
        return sys_lseek(a as u32, b as i64, c as u32) as u64;
    }
    // 读取用户传入的 NUL 结尾路径（最多 4095 字节）。
    let read_path = |ptr: u64| -> Result<alloc::string::String, i32> {
        let mut pbuf = [0u8; 4096];
        // 按字节读到 NUL：调用方可以传精确长度的 CString，不要求 4 KiB 连续可读。
        let len = copy_user_str(ptr, &mut pbuf)?;
        alloc::string::String::from_utf8(pbuf[..len].to_vec()).map_err(|_| EFAULT)
    };
    let ret: i32 = match nr as u32 {
        abi::SYS_EXIT => sys_exit(a as i32),
        abi::SYS_FORK => {
            let t0 = crate::time::now_ns();
            let r = sys_fork();
            // 启动遥测:fork 耗时(µs)。
            crate::flight::trace(23, ((crate::time::now_ns() - t0) / 1000) as u64);
            r
        }
        abi::SYS_EXECVE => {
            let t0 = crate::time::now_ns();
            let r = sys_exec(a, b, c);
            // 成功的 exec 不返回(enter_user);此 trace 只覆盖失败路径。
            crate::flight::trace(24, ((crate::time::now_ns() - t0) / 1000) as u64);
            r
        }
        abi::SYS_SPAWN => {
            let t0 = crate::time::now_ns();
            let r = sys_spawn(a, b, c, d as u32, e as u32);
            crate::flight::trace(25, ((crate::time::now_ns() - t0) / 1000) as u64);
            r
        }
        abi::SYS_READ => sys_read(a as u32, b, c as u32),
        abi::SYS_WRITE => sys_write(a as u32, b, c as u32),
        abi::SYS_OPEN => {
            let t0 = crate::time::now_ns();
            let r = sys_open(a, b as u32, c as u32);
            // 启动遥测:open(含路径解析)耗时(µs)。
            crate::flight::trace(25, ((crate::time::now_ns() - t0) / 1000) as u64);
            r
        }
        abi::SYS_OPENAT => sys_openat(a as i32, b, c as u32, d as u32),
        abi::SYS_MKDIRAT => sys_mkdirat(a as i32, b, c as u32),
        abi::SYS_CLOSE => sys_close(a as u32),
        abi::SYS_CLOSE_RANGE => sys_close_range(a as u32, b as u32, c as u32),
        abi::SYS_WAIT => sys_wait(a),
        abi::SYS_CREAT => sys_creat(a),
        abi::SYS_UNLINK => sys_unlink(a),
        abi::SYS_CHDIR => sys_chdir(a),
        abi::SYS_MKNOD => sys_mknod(a as i32, b, c as u32),
        abi::SYS_GETPID => sched::current_pid() as i32,
        abi::SYS_GETUID => crate::security::current().ruid as i32,
        abi::SYS_ACCESS => sys_access(a, b as u32),
        abi::SYS_GETGID => crate::security::current().rgid as i32,
        abi::SYS_UMASK => sys_umask(a as u32),
        abi::SYS_KILL => sys_kill(a as i32, b as u32),
        abi::SYS_SIGQUEUE => sys_sigqueue(a as i32, b as u32, c),
        abi::SYS_SIGEVENT => sys_sigevent(a as i32, b as u32, c, d as i32),
        abi::SYS_RENAME => sys_rename(a, b),
        abi::SYS_MKDIR => sys_mkdir(a, b as u32),
        abi::SYS_RMDIR => sys_rmdir(a),
        abi::SYS_DUP => sys_dup(a as u32),
        abi::SYS_PIPE => sys_pipe(a),
        abi::SYS_TTY_COL => crate::vga::WRITER.get().cursor().1 as i32,
        abi::SYS_GETENV => sys_getenv(a, b, c as u32),
        abi::SYS_SETENV => sys_setenv(a, b),
        abi::SYS_UNSETENV => sys_unsetenv(a),
        abi::SYS_SIGACTION => sys_sigaction(a as u32, b),
        abi::SYS_IOCTL => sys_ioctl(a as u32, b, c),
        abi::SYS_SETPGID => sys_setpgid(a as u32, b as u32),
        abi::SYS_GETPGRP => sys_getpgrp(),
        abi::SYS_SETSID => sys_setsid(),
        abi::SYS_GETPGID => sys_getpgid(a as u32),
        abi::SYS_GETSID => sys_getsid(a as u32),
        abi::SYS_TCGETPGRP => sys_tcgetpgrp(a as u32),
        abi::SYS_TCSETPGRP => sys_tcsetpgrp(a as u32, b as u32),
        abi::SYS_DUP2 => sys_dup2(a as u32, b as u32),
        abi::SYS_GETPPID => {
            let pid = sched::current_pid();
            process::table_locked()
                .iter()
                .find(|p| p.pid == pid)
                .map(|p| p.ppid as i32)
                .unwrap_or(0)
        }
        abi::SYS_RTC_READ => sys_rtc_read(a, b as u32),
        abi::SYS_SYSLOG => sys_syslog(a as i32, b, c as usize),
        abi::SYS_REBOOT => {
            // 兼容旧 ABI:无参数 = 关机;新语义 a=1 = 重启。
            if a == 1 {
                crate::acpi::reboot();
            } else {
                crate::acpi::power_off();
            }
        }
        abi::SYS_STAT => sys_stat(a, b),
        abi::SYS_FSTAT => sys_fstat(a as u32, b),
        abi::SYS_CHMOD => sys_chmod(a, b as u32),
        abi::SYS_STAT_META => sys_stat_meta(a, b),
        abi::SYS_FSTAT_META => sys_fstat_meta(a as u32, b),
        abi::SYS_FSTATAT => sys_fstatat(a as i32, b, c, d as u32),
        abi::SYS_STATX => sys_statx(a, b),
        abi::SYS_FSTATX => sys_fstatx(a as u32, b),
        abi::SYS_FSTATATX => sys_fstatatx(a as i32, b, c, d as u32),
        abi::SYS_UNLINKAT => sys_unlinkat(a as i32, b, c as u32),
        abi::SYS_FACCESSAT => sys_faccessat(a as i32, b, c as u32, d as u32),
        abi::SYS_FCHMODAT => sys_fchmodat(a as i32, b, c as u32, d as u32),
        abi::SYS_FCHOWNAT => sys_fchownat(a as i32, b, c as u32, d as u32, e as u32),
        abi::SYS_RENAMEAT => sys_renameat(a as i32, b, c as i32, d),
        abi::SYS_FCHDIR => sys_fchdir(a as u32),
        abi::SYS_SYMLINK => sys_symlink(a, b as i32, c),
        abi::SYS_LINK => sys_link(a as i32, b, c as i32, d),
        abi::SYS_FCNTL => sys_fs::sys_fcntl(a as u32, b as u32, c),
        abi::SYS_READLINK => sys_readlink(a as i32, b, c, d as u32),
        abi::SYS_UTIMENSAT => sys_fs::sys_utimensat(a as i32, b, c, d as u32),
        abi::SYS_FUTIMENS => sys_fs::sys_futimens(a as u32, b),
        abi::SYS_SETUID => sys_setuid(a as u32),
        abi::SYS_SETGID => sys_setgid(a as u32),
        abi::SYS_SYSTEM_WRITE => sys_system_write(a as u32),
        abi::SYS_GETEUID => crate::security::current().euid as i32,
        abi::SYS_GETEGID => crate::security::current().egid as i32,
        abi::SYS_GETRLIMIT => sys_getrlimit(a as u32, b),
        abi::SYS_PRLIMIT64 => sys_prlimit64(a as i32, b as u32, c, d),
        abi::SYS_GETGROUPS => sys_getgroups(a as u32, b),
        abi::SYS_SETGROUPS => sys_setgroups(a as u32, b),
        abi::SYS_SETEUID => sys_seteuid(a as u32),
        abi::SYS_SETEGID => sys_setegid(a as u32),
        abi::SYS_SETREUID => sys_setreuid(a as u32, b as u32),
        abi::SYS_SETREGID => sys_setregid(a as u32, b as u32),
        abi::SYS_SETRESUID => sys_setresuid(a as u32, b as u32, c as u32),
        abi::SYS_SETRESGID => sys_setresgid(a as u32, b as u32, c as u32),
        abi::SYS_GETRESUID => sys_getresuid(a, b, c),
        abi::SYS_GETRESGID => sys_getresgid(a, b, c),
        abi::SYS_MUNMAP => sys_munmap(a, b),
        abi::SYS_FTRUNCATE => sys_ftruncate(a as u32, b),
        abi::SYS_WAIT4 => sys_waitpid(a as i32, b, c as u32),
        abi::SYS_SIGRETURN => sys_sigreturn(),
        abi::SYS_CLONE => sys_clone(a, b, c),
        abi::SYS_MPROTECT => sys_mprotect(a, b, c as u32),
        abi::SYS_SIGRESTORER => sys_sigrestorer(a),
        abi::SYS_ARCH_PRCTL => sys_arch_prctl(a, b),
        abi::SYS_RTLD_REGISTER_FINI => sys_rtld_register_fini(a),
        abi::SYS_RTLD_REGISTER_TLS => sys_rtld_register_tls(a, b, c, d, e, f),
        abi::SYS_RTLD_UNREGISTER_TLS => sys_rtld_unregister_tls(a),
        abi::SYS_RTLD_ROLLBACK_TLS => sys_rtld_rollback_tls(a),
        abi::SYS_RTLD_ENTER => sys_rtld_enter(a, b),
        abi::SYS_RTLD_MAP_LIBRARY_PAGE => sys_rtld_map_library_page(a, b, c),
        abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGE => sys_rtld_map_shared_image_page(a, b, c, d),
        abi::SYS_RTLD_MAP_LIBRARY_PAGES => return sys_rtld_map_library_pages(a, b, c, d) as i64 as u64,
        abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGES => {
            return sys_rtld_map_shared_image_pages(a, b, c, d, e) as i64 as u64
        }
        abi::SYS_RTLD_TLS_MODULE_OFFSET => return sys_rtld_tls_module_offset(a),
        abi::SYS_RTLD_EPOCH => return sys_rtld_epoch(a, b),
        abi::SYS_VOL_MOUNT => return sys_vol_mount(a as u32) as i64 as u64,
        abi::SYS_VOL_UMOUNT => return sys_vol_umount(a) as i64 as u64,
        abi::SYS_VOL_NAME => {
            return sys_vol_name(a as u32, b, c as u32) as i64 as u64
        }
        abi::SYS_VOL_SCAN => return sys_vol_scan() as i64 as u64,
        abi::SYS_MOUNT => return sys_mount(a, b) as i64 as u64,
        abi::SYS_UMOUNT => return sys_umount(a) as i64 as u64,
        abi::SYS_POINTER_POLL => return sys_pointer_poll() as i64 as u64,
        abi::SYS_FS_MKFS => return sys_fs_mkfs(a as u32, b) as i64 as u64,
        // ---- 用户态 USB 外设类驱动(usbdrv 服务专用,root) ----
        abi::SYS_UDRV_HID_READ => {
            return sys_udrv::sys_udrv_hid_read(a, b) as i64 as u64
        }
        abi::SYS_UDRV_INPUT_INJECT => {
            return sys_udrv::sys_udrv_input_inject(a, b, c) as i64 as u64
        }
        abi::SYS_UDRV_DBG_PRINT => {
            return sys_udrv::sys_udrv_dbg_print(a, b as u32) as i64 as u64
        }
        abi::SYS_UDRV_PCI_INFO => {
            return sys_udrv::sys_udrv_pci_info(a, b, c, d) as i64 as u64
        }
        abi::SYS_UDRV_DOMAIN_CREATE => {
            return sys_udrv::sys_udrv_domain_create(a, b) as i64 as u64
        }
        abi::SYS_UDRV_DEVICE_GRANT => {
            return sys_udrv::sys_udrv_device_grant(a, b) as i64 as u64
        }
        abi::SYS_UDRV_DEVICE_CLAIM => {
            return sys_udrv::sys_udrv_device_claim(a) as i64 as u64
        }
        abi::SYS_UDRV_DEVICE_RELEASE => {
            return sys_udrv::sys_udrv_device_release(a) as i64 as u64
        }
        abi::SYS_UDRV_DEVICE_GRANT_CLASS => {
            return sys_udrv::sys_udrv_device_grant_class(a, b) as i64 as u64
        }
        abi::SYS_UDRV_MMIO_MAP => {
            return sys_udrv::sys_udrv_mmio_map(a, b, c) as u64
        }
        abi::SYS_UDRV_DMA_ALLOC => {
            return sys_udrv::sys_udrv_dma_alloc(a, b, c, d) as i64 as u64
        }
        abi::SYS_UDRV_DMA_FREE => {
            return sys_udrv::sys_udrv_dma_free(a, b) as i64 as u64
        }
        abi::SYS_UDRV_DMA_SYNC => {
            return sys_udrv::sys_udrv_dma_sync(a, b) as i64 as u64
        }
        abi::SYS_UDRV_IRQ_SUBSCRIBE => {
            return sys_udrv::sys_udrv_irq_subscribe(a, b) as i64 as u64
        }
        abi::SYS_UDRV_PCI_CFG_READ => {
            return sys_udrv::sys_udrv_pci_cfg_read(a, b, c) as u64
        }
        abi::SYS_UDRV_PCI_CFG_WRITE => {
            return sys_udrv::sys_udrv_pci_cfg_write(a, b, c, d) as i64 as u64
        }
        abi::SYS_NET_RES_DELIVER => {
            return sys_udrv::sys_net_res_deliver(a, b) as i64 as u64
        }
        abi::SYS_SCHED_GETPARAM => sys_sched_getparam(a as u32, b),
        abi::SYS_SCHED_SETSCHEDULER => sys_sched_setscheduler(a as u32, b as u32, c),
        abi::SYS_SCHED_GETSCHEDULER => sys_sched_getscheduler(a as u32),
        abi::SYS_SCHED_YIELD => {
            sched::sched_yield_current();
            0
        }
        abi::SYS_GETCWD => sys_getcwd(a, b as u32),
        abi::SYS_SCHED_SETPARAM => sys_sched_setparam(a as u32, b as u32),
        abi::SYS_FUTEX => sys_futex(a, b as i32, c as i32, d, e, f),
        abi::SYS_GETDENTS64 => sys_getdents(a as u32, b, c as u32),
        abi::SYS_GETPROCS => sys_getprocs(a, b as u32),
        abi::SYS_KSTAT => sys_kstat(a),
        abi::SYS_SLABSTAT => sys_slabstat(a),
        abi::SYS_PROC_INFO => sys_proc_info(a as u32, b),
        abi::SYS_PROC_ENV => sys_proc_env(a as u32, b, c as u32),
        abi::SYS_CLOCK_GETTIME => sys_clock_gettime(a as u32, b),
        abi::SYS_NANOSLEEP => sys_nanosleep(a, b),
        abi::SYS_CLOCK_NANOSLEEP => return sys_clock_nanosleep(a as u32, b as u32, c, d) as i64 as u64,
        abi::SYS_POLL => sys_poll(a, b as u32, c as i32),
        abi::SYS_SELECT => sys_select(a as u32, b, c, d, e),
        abi::SYS_EXIT_GROUP => sys_exit(a as i32),
        abi::SYS_GETTID => sched::current_tid() as i32,
        abi::SYS_THREAD_EXIT => sys_thread_exit(a as i32),
        abi::SYS_PORT_CREATE => sys_port_create(a as u32),
        abi::SYS_PORT_SEND => sys_port_send(a as u32, b, c as u32, d, e as u32),
        abi::SYS_PORT_RECV => sys_port_recv(a as u32, b, c as u32, d, e as u32),
        abi::SYS_PORT_TRYRECV => sys_port_tryrecv(a as u32, b, c as u32),
        abi::SYS_PORT_RECV_TIMEOUT => sys_port_recv_timeout(a as u32, b, c as u32, d, e as u32, f as u32),
        abi::SYS_PORT_CREATE_EX => sys_port_create_ex(a as u32, b as u32),
        abi::SYS_PORT_SEND_EX => sys_port_send_ex(a as u32, b, c as u32, d, e as u32, f as u32),
        abi::SYS_PORT_PEER => sys_port_peer(a as u32, b),
        abi::SYS_INPUT_BYTE_POP => sys_input_byte_pop(),
        abi::SYS_SESSION_LOCK => sys_session::sys_session_lock(a),
        abi::SYS_SIGNAL_CREATE => sys_sig_create(a as u32),
        abi::SYS_SIGNAL_POST => sys_sig_post(a as u32),
        abi::SYS_SIGNAL_WAIT => sys_sig_wait(a as u32),
        abi::SYS_SIGNAL_TRYWAIT => sys_sig_trywait(a as u32),
        abi::SYS_SHM_CREATE => sys_shm_create(a),
        abi::SYS_SHM_MAP => return sys_shm_map(a as u32),
        abi::SYS_SHM_OPEN => sys_shm_open(a, b as u32, c as u32),
        abi::SYS_SHM_UNLINK => sys_shm_unlink(a),
        abi::SYS_MLOCK => sys_mlock(a, b),
        abi::SYS_MUNLOCK => sys_munlock(a, b),
        abi::SYS_MLOCKALL => sys_mlockall(a as u32),
        abi::SYS_MUNLOCKALL => sys_munlockall(),
        abi::SYS_SIGNAL_WAIT_TO => sys_sig_wait_to(a as u32, b),
        abi::SYS_SIGNAL_VALUE => sys_sig_value(a as u32),
        abi::SYS_SEM_OPEN => sys_sem_open(a, b as u32, c as u32, d as u32),
        abi::SYS_SEM_UNLINK => sys_sem_unlink(a),
        abi::SYS_MQ_OPEN => sys_mq_open(a, b as u32, c as u32, d as u32, e as u32),
        abi::SYS_MQ_SEND => sys_mq_send(a as u32, b, c as u32, d as u32),
        abi::SYS_MQ_RECV => sys_mq_recv(a as u32, b, c as u32, d, e),
        abi::SYS_MQ_NOTIFY => sys_mq_notify(a as u32, b as u32, c, d as u32),
        abi::SYS_MQ_TIMEDSEND => sys_mq_timedsend(a as u32, b, c as u32, d as u32, e),
        abi::SYS_MQ_UNLINK => sys_mq_unlink(a),
        abi::SYS_MQ_GETATTR => sys_mq_getattr(a as u32, b),
        abi::SYS_SIGACTION_EX => sys_sigaction_ex(a as u32, b, c as u32),
        abi::SYS_SIGALTSTACK => sys_sigaltstack(a, b),
        abi::SYS_SIGSUSPEND_HIT => sys_sigsuspend_hit(),
        abi::SYS_TIME_DIAG => sys_time_diag(a),
        abi::SYS_PSELECT => {
            sys_pselect(a as u32, b, c, d, e, f)
        }
        abi::SYS_SHM_UNMAP => sys_shm_unmap(a as u32),
        abi::SYS_SHM_GET_ATTRS => sys_shm_get_attrs(a as u32, b),
        abi::SYS_SHM_RESIZE => sys_shm_resize(a as u32, b),
        abi::SYS_NS_CREATE => sys_ns_create(a),
        abi::SYS_NS_REGISTER => sys_ns_register(a as u32, b as u32),
        abi::SYS_NS_LOOKUP => sys_ns_lookup(a, b),
        abi::SYS_NS_LIST => sys_ns_list(a, b as u32),
        abi::SYS_NS_WATCH => sys_ns_watch(a as u32, b as u32),
        abi::SYS_NS_SET_INFO => sys_ns_set_info(a as u32, b, c as u32, d, e as u32),
        abi::SYS_NS_LIST_EX => sys_ns_list_ex(a, b as u32),
        abi::SYS_NS_UNREGISTER => sys_ns_unregister(a as u32),
        abi::SYS_CAP_CLOSE => sys_cap_close(a as u32),
        abi::SYS_CAP_CLONE => sys_cap_clone(a as u32),
        abi::SYS_CAP_GET_TYPE => sys_cap_get_type(a as u32),
        abi::SYS_PORT_SETOPT => sys_port_setopt(a as u32, b as u32),
        abi::SYS_PORT_ACCEPT => sys_port_accept(a as u32, b),
        abi::SYS_PORT_POLL => sys_port_poll(a as u32),
        abi::SYS_SHM_CREATE_EX => sys_shm_create_ex(a, b as u32),
        abi::SYS_SHM_GET_ATTRS_EX => sys_shm_get_attrs_ex(a as u32, b),
        abi::SYS_CAP_CLONE_RIGHTS => sys_cap_clone_rights(a as u32, b as u32),
        abi::SYS_CAP_QUERY => sys_cap_query(a as u32, b),
        abi::SYS_CAP_RESTRICT => sys_cap_restrict(a as u32, b as u32),
        abi::SYS_CAP_GRANT | abi::SYS_CAP_TRANSFER => {
            sys_cap_grant(a as u32, b as i32, c)
        }
        abi::SYS_CAP_REVOKE => sys_cap_revoke(a as u32),
        abi::SYS_SANDBOX_CREATE => {
            sys_sandbox_create(a as u32, b as u32)
        }
        abi::SYS_SANDBOX_ENTER => sys_sandbox_enter(a as u32),
        abi::SYS_SANDBOX_SET_POLICY => {
            sys_sandbox_set_policy(a as u32, b as u32, c as u32)
        }
        abi::SYS_SANDBOX_QUERY_POLICY => sys_sandbox_query(a as u32, b),
        abi::SYS_AUDIT_OPEN => sys_audit_open(a as u32),
        abi::SYS_AUDIT_READ => sys_audit_read(a, b as u32),
        abi::SYS_AUDIT_SET_FILTER => sys_audit_set_filter(a as u32),
        abi::SYS_PRIVILEGE_DROP => sys_privilege_drop(a as u32),
        abi::SYS_CRED_GET => sys_cred_get(a),
        abi::SYS_GETRANDOM => sys_getrandom(a, b as u32, c as u32),
        abi::SYS_NS_REGISTER_NAMED => sys_ns_register_named(a as u32, b, c as u32),
        abi::SYS_NS_LOOKUP_IN => sys_ns_lookup_in(a as u32, b, c),
        abi::SYS_SCHEDSTAT => return sys_schedstat(a as i32),
        abi::SYS_SWAPOUT => return sys_swapout() as u64,
        abi::SYS_DEVMGR_DEVLIST => return sys_devmgr_devlist(a, b as u32) as u64,
        abi::SYS_DEVMGR_DRIVER_REGISTER => return sys_devmgr_driver_register(a, b as u32) as i64 as u64,
        abi::SYS_DEVMGR_DRIVER_HEARTBEAT => return sys_devmgr_heartbeat(a as usize) as i64 as u64,
        abi::SYS_DEVMGR_EVENTS => return sys_devmgr_events(a, b as u32) as i64 as u64,
        abi::SYS_DEVMGR_HB_AGE => return sys_devmgr_hb_age(a as usize) as u64,
        abi::SYS_DEVMGR_DRIVER_UNREGISTER => return sys_devmgr_driver_unregister(a as usize) as i64 as u64,
        abi::SYS_DEVMGR_SET_STATE => return sys_devmgr_set_state(a as usize, b as u32) as i64 as u64,
        abi::SYS_DEVMGR_SHM_CREATE => return sys_devmgr_shm_create(a, b) as i64 as u64,
        abi::SYS_DEVMGR_ATTACH => return sys_devmgr_shm_attach(a) as i64 as u64,
        abi::SYS_DEVMGR_LOOKUP => return sys_devmgr_shm_lookup(a) as i64 as u64,
        abi::SYS_DEVMGR_SVC_REGISTER => return sys_svc_register(a, b) as i64 as u64,
        abi::SYS_DEVMGR_SVC_QUERY => return sys_svc_query(a) as i64 as u64,
        abi::SYS_KMOD_STATUS => return sys_kmod_status(a, b as u32) as i64 as u64,
        abi::SYS_KMOD_LOAD => return sys_kmod_load(a) as i64 as u64,
        abi::SYS_KMOD_UNLOAD => return sys_kmod_unload(a) as i64 as u64,
        abi::SYS_KMOD_BIND => return sys_kmod_bind(a) as i64 as u64,
        abi::SYS_KMOD_UNBIND => return sys_kmod_unbind(a) as i64 as u64,
        abi::SYS_KMOD_RESET => return sys_kmod_reset(a) as i64 as u64,
        abi::SYS_PTY_ALLOC => return sys_pty_alloc(a, b as u32, c as u32) as i64 as u64,
        abi::SYS_PTY_QUERY => return sys_pty_query(a, b as u32, c as u32) as i64 as u64,
        abi::SYS_PTY_OPEN_SLAVE => return sys_pty_open_slave(a as u32, b as u32) as i64 as u64,
        abi::SYS_CONSOLE_WRITE => return sys_console_write(a, b as u32) as i64 as u64,
        abi::SYS_FB_INFO => return sys_fb_info(a, b as u32) as i64 as u64,
        abi::SYS_FB_BLIT => {
            let r = sys_fs::sys_fb_blit(a, b, c);
            // 统一符号扩展 64 位 errno(此前 & 0xFFFFFFFF 零扩展:原始 syscall
            // 消费者按 rax<0 判错会把 0xFFFFFFEA 当成功)。
            return (r as i64) as u64;
        },
        abi::SYS_FB_TAKEOVER => {
            let r = sys_fs::sys_fb_takeover(a != 0);
            return (r as i64) as u64;
        },
        abi::SYS_FB_RELEASE => {
            let r = sys_fs::sys_fb_release();
            return (r as i64) as u64;
        },
        abi::SYS_FB_SNAPSHOT => {
            return sys_fs::sys_fb_snapshot(a, b as u32) as i64 as u64;
        },
        abi::SYS_FB_MAP => {
            return sys_fs::sys_fb_map(a) as u64;
        },
        abi::SYS_FB_VBLANK => return sys_fs::sys_fb_vblank(a, b as u32, c) as i64 as u64,
    // 硬件光标平面：换位图 / 搬位置。arg 打包同其它 fb 调用（低 32 高 32）。
    abi::SYS_FB_CURSOR => {
        return sys_fs::sys_fb_cursor(a, b as u32, (c & 0xFFFF_FFFF) as u32, (c >> 32) as u32)
            as i64 as u64
    }
    abi::SYS_FB_CURSOR_MOVE => return sys_fs::sys_fb_cursor_move(a, b) as i64 as u64,
    abi::SYS_FB_FLUSH => {
            return sys_fs::sys_fb_flush(a, b) as u64;
        },
    // §6.23 外部扫描源：客户端 shm 直挂 scanout（真零拷贝）。
    abi::SYS_SCANOUT_BIND => return sys_fs::sys_scanout_bind(a as u32, b as u32) as i64 as u64,
    abi::SYS_SCANOUT_FLUSH => return sys_fs::sys_scanout_flush(a, b) as i64 as u64,
    abi::SYS_SCANOUT_UNBIND => return sys_fs::sys_scanout_unbind() as i64 as u64,
    // §6.28 独立 GPU 可见缓冲（客户端 surface → 独立纹理资源）。
    abi::SYS_GBUF => return sys_fs::sys_gbuf(a as u32, b, c, d, e) as i64 as u64,
    abi::SYS_SCHED_SETAFFINITY => return sys_sched_setaffinity(a as i32, b, c) as i64 as u64,
    abi::SYS_SCHED_GETAFFINITY => return sys_sched_getaffinity(a as i32, b, c) as i64 as u64,
    abi::SYS_LAST_SCHED => return sys_last_sched(a as i32) as i64 as u64,
    abi::SYS_TIMERFD_CREATE => return sys_timerfd_create(a as u32, b as u32) as i64 as u64,
    abi::SYS_TIMERFD_SETTIME => return sys_timerfd_settime(a as u32, b as u32, c, d) as i64 as u64,
    abi::SYS_TIMERFD_GETTIME => return sys_timerfd_gettime(a as u32, b) as i64 as u64,
    abi::SYS_BOOT_LOG_DUMP => return sys_fs::sys_boot_log_dump(a as u64, b as u32) as i64 as u64,
    abi::SYS_CHOWN => return sys_fs::sys_chown(a, b as u32, c as u32) as i64 as u64,
    abi::SYS_LCHOWN => return sys_fs::sys_chown(a, b as u32, c as u32) as i64 as u64,
    abi::SYS_FSYNC => return sys_fs::sys_fsync(a as u32) as i64 as u64,
    abi::SYS_REBOOT_HARD => { crate::acpi::reboot(); }
    abi::SYS_FLOCK => return sys_fs::sys_flock(a as u32, b as u32) as i64 as u64,
    abi::SYS_FCHMOD => return sys_fs::sys_fchmod(a as u32, b as u32) as i64 as u64,
    abi::SYS_FCHOWN => return sys_fs::sys_fchown(a as u32, b as u32, c as u32) as i64 as u64,
    abi::SYS_RESIZE => return sys_fs::sys_resize(a) as i64 as u64,
    abi::SYS_IOQ_SUBMIT => return sys_ioq_submit(a, b as u32, c as u32) as i64 as u64,
        abi::SYS_MSYNC => return sys_msync(a, b, c as u32) as i64 as u64,
        abi::SYS_BLK_FLUSH => {
            // blk_flush()：显式块层回写 + 设备 FLUSH。VFS 写后缓冲先落下，
            // 否则 blk_flush 之后数据仍可能停在 wbuf 里。
            crate::vfs::flush_all();
            return crate::blkcache::flush().map_or(EIO, |_| 0) as i64 as u64;
        }
        abi::SYS_SNAP_CREATE => {
            crate::blkcache::snap_create().map_or(ENOSPC, |id| id as i32)
        }
        abi::SYS_SNAP_LIST => {
            // 列表写入用户缓冲:a=buf b=max_count,返回快照数。
            let ids = crate::blkcache::snap_list();
            let n = (ids.len() as u32).min(b as u32);
            let mut fault = false;
            for (i, id) in ids.iter().take(n as usize).enumerate() {
                let pa = a + (i as u64) * 8;
                if copy_to_user(pa, &id.to_le_bytes()).is_err() {
                    fault = true;
                    break;
                }
            }
            if fault {
                EFAULT
            } else {
                n as i32
            }
        }
        abi::SYS_SNAP_RESTORE => {
            let r = crate::blkcache::snap_restore(a as u64);
            if r.is_err() {
                EINVAL
            } else {
                // 块级回滚使 FS 内存世代失效:重挂载根文件系统。
                if crate::redoxfs_fs::remount().is_err() {
                    EIO
                } else {
                    0
                }
            }
        }
        abi::SYS_SNAP_DELETE => {
            crate::blkcache::snap_delete(a as u64).map_or(EINVAL, |_| 0)
        }
        abi::SYS_BOOT_UPDATE_BEGIN => {
            if !crate::security::current().is_root() {
                EPERM
            } else {
                crate::blkcache::boot_update_begin().map_or(ENOSPC, |id| id as i32)
            }
        }
        abi::SYS_BOOT_UPDATE_COMMIT => {
            if !crate::security::current().is_root() {
                EPERM
            } else {
                crate::blkcache::boot_update_commit().map_or(ENOSPC, |id| id as i32)
            }
        }
        abi::SYS_BOOT_CONFIRM => {
            if !crate::security::current().is_root() {
                EPERM
            } else {
                crate::blkcache::boot_confirm() as i32
            }
        }
        abi::SYS_BOOT_STATUS => {
            let (active, prev, pending, tries) = crate::blkcache::boot_status();
            let mut raw = [0u8; 32];
            raw[0..8].copy_from_slice(&active.to_le_bytes());
            raw[8..16].copy_from_slice(&prev.to_le_bytes());
            raw[16..24].copy_from_slice(&pending.to_le_bytes());
            raw[24..28].copy_from_slice(&tries.to_le_bytes());
            if a != 0 && copy_to_user(a, &raw).is_err() { EFAULT } else { 0 }
        }
        abi::SYS_SNAP_VIEW_OPEN => {
            if !crate::security::current().is_root() {
                EPERM
            } else {
                crate::redoxfs_fs::snapshot_fs_open(a as u64)
                    .map_or(EIO, |_| 0)
            }
        }
        abi::SYS_SNAP_VIEW_CLOSE => {
            if !crate::security::current().is_root() {
                EPERM
            } else {
                crate::redoxfs_fs::snapshot_fs_close(a);
                0
            }
        }
        abi::SYS_AIO_SUBMIT => {
            let vfd = match sys_fs::resolve_vfd(a as u32) {
                Ok(v) => v,
                Err(e) => return e as i64 as u64,
            };
            let op = b as u8;
            if op > crate::aio::AIO_WRITE {
                return EINVAL as i64 as u64;
            }
            let len = (e as usize).min(crate::aio::AIO_MAX_LEN);
            if len == 0 {
                return EINVAL as i64 as u64;
            }
            if check_user_ptr(d, len as u64).is_err() {
                return EFAULT as i64 as u64;
            }
            let mut data = alloc::vec::Vec::new();
            if op == crate::aio::AIO_WRITE {
                data = alloc::vec![0u8; len];
                if copy_from_user(d, &mut data).is_err() {
                    return EFAULT as i64 as u64;
                }
            }
            let completion = if f == 0 {
                0
            } else {
                let Some(slot) = current_proc_slot() else { return ESRCH as i64 as u64 };
                match fd_entry(slot, f as usize).object {
                    process::CapObject::PortRecv(id) | process::CapObject::PortSend(id) => id,
                    _ => return EINVAL as i64 as u64,
                }
            };
            match crate::aio::submit(vfd, op, c, d, len, data, completion) {
                Ok(id) => id as i32,
                Err(e) => e,
            }
        }
        abi::SYS_AIO_CANCEL => crate::aio::cancel(a) as i32,
        abi::SYS_AIO_POLL => {
            crate::aio::run_batch((a as usize).min(64)) as i32
        }
        abi::SYS_SNAP_VIEW_READ => {
            if !crate::security::current().is_root() {
                return EPERM as i64 as u64;
            }
            let mut pbuf = [0u8; 256];
            let plen = match copy_user_str(b, &mut pbuf) {
                Ok(n) => n,
                Err(e) => return e as i64 as u64,
            };
            let path = match core::str::from_utf8(&pbuf[..plen]) {
                Ok(s) => s,
                Err(_) => return EINVAL as i64 as u64,
            };
            let n = (e as usize).min(64 * 1024);
            if n == 0 {
                return 0;
            }
            if check_user_ptr(d, n as u64).is_err() {
                return EFAULT as i64 as u64;
            }
            let mut buf = alloc::vec![0u8; n];
            match crate::redoxfs_fs::snapshot_read(a, path, c, &mut buf) {
                Ok(got) => {
                    if got > 0 && copy_to_user(d, &buf[..got]).is_err() {
                        EFAULT
                    } else {
                        got as i32
                    }
                }
                Err(_) => EIO,
            }
        }
        // ---- socket 族(BSD 号,spec 网络模块 M2/M4) ----
        abi::SYS_SOCKET => sys_socket::sys_socket(a, b, c),
        abi::SYS_BIND => sys_socket::sys_bind(a, b, c),
        abi::SYS_LISTEN => sys_socket::sys_listen(a, b),
        abi::SYS_CONNECT => sys_socket::sys_connect(a, b, c),
        abi::SYS_ACCEPT => sys_socket::sys_accept(a, b, c, d),
        abi::SYS_SENDTO => sys_socket::sys_sendto(a, b, c, d, e, f),
        abi::SYS_SEND => sys_socket::sys_send(a, b, c, d),
        abi::SYS_SENDMSG => sys_socket::sys_sendmsg(a, b, c),
        abi::SYS_RECVFROM => sys_socket::sys_recvfrom(a, b, c, d, e, f),
        abi::SYS_RECV => sys_socket::sys_recv(a, b, c, d),
        abi::SYS_RECVMSG => sys_socket::sys_recvmsg(a, b, c),
        abi::SYS_SOCKETPAIR => sys_socket::sys_socketpair(a, b, c, d),
        abi::SYS_IF_NAMETOINDEX => sys_socket::sys_if_nametoindex(a),
        abi::SYS_GETSOCKNAME => sys_socket::sys_getsockname(a, b, c),
        abi::SYS_GETPEERNAME => sys_socket::sys_getpeername(a, b, c),
        abi::SYS_GETSOCKOPT => sys_socket::sys_getsockopt(a, b, c, d, e),
        abi::SYS_SETSOCKOPT => sys_socket::sys_setsockopt(a, b, c, d, e),
        abi::SYS_SHUTDOWN => sys_socket::sys_shutdown(a, b),
        // ---- Bundle 包管理（fpmd 优先，内核注册表回退） ----
        abi::SYS_BUNDLE_QUERY => {
            // a=key 指针（0 时按 d 中的实例 id 查询）；b=out；c=out_len；d=id。
            let out_len = if c == 0 { 64 * 1024 } else { (c as usize).min(64 * 1024) };
            let mut buf = alloc::vec![0u8; out_len];
            let mut kbuf = [0u8; 256];
            let key_len = if a == 0 {
                0
            } else {
                match copy_user_str(a, &mut kbuf) {
                    Ok(len) => len,
                    Err(_) => return EFAULT as i32 as u64,
                }
            };
            let r = crate::bundle::syscalls::query_into(&kbuf[..key_len], d as u32, &mut buf);
            if r < 0 {
                r
            } else if check_user_ptr(b, r as u64).is_err()
                || copy_to_user(b, &buf[..r as usize]).is_err()
            {
                EFAULT
            } else {
                r
            }
        }
        abi::SYS_BUNDLE_LIST => {
            // a=out；b=out_len。
            let out_len = if b == 0 { 64 * 1024 } else { (b as usize).min(64 * 1024) };
            let mut buf = alloc::vec![0u8; out_len];
            let r = crate::bundle::syscalls::list_into(&mut buf);
            if r < 0 {
                r
            } else if check_user_ptr(a, r as u64).is_err()
                || copy_to_user(a, &buf[..r as usize]).is_err()
            {
                EFAULT
            } else {
                r
            }
        }
        abi::SYS_BUNDLE_UNINSTALL => {
            // a=id；b=孤儿 runtime 数组 out；c=out 长度（字节，可为 0）。
            let refcount = crate::bundle::BUNDLE_REGISTRY
                .read()
                .by_id(a as u32)
                .map(|entry| entry.process_refcount)
                .unwrap_or(0);
            match crate::bundle::syscalls::uninstall(a as u32, refcount) {
                Ok((status, orphans)) => {
                    if status == 1 {
                        crate::bundle::syscalls::signal_instance(a as u32, 15); // SIGTERM
                    }
                    if b != 0 {
                        // 输出帧：count u32 | id u32 * count（无孤儿时 count=0）。
                        let mut bytes = alloc::vec::Vec::with_capacity(4 + orphans.len() * 4);
                        bytes.extend_from_slice(&(orphans.len() as u32).to_le_bytes());
                        for id in &orphans {
                            bytes.extend_from_slice(&id.to_le_bytes());
                        }
                        if check_user_ptr(b, bytes.len() as u64).is_err()
                            || (c as usize) < bytes.len()
                            || copy_to_user(b, &bytes).is_err()
                        {
                            return EFAULT as u64;
                        }
                    }
                    status
                }
                Err(e) => e,
            }
        }
        abi::SYS_BUNDLE_SYSTEM_LEASE => {
            // a=1 grant / 0 revoke；b=目标 pid；c=update_id 指针（grant 时）。
            // 仅 PID 1 可调用；租约状态由 fpmd 持有并用于 install_system 授权。
            if sched::current_pid() != 1 {
                EPERM
            } else if a == 0 {
                match crate::bundle::syscalls::lease(0, b as u32, &[]) {
                    Ok(()) => 0,
                    Err(e) => e,
                }
            } else {
                match read_path(c) {
                    Ok(update_id) => {
                        match crate::bundle::syscalls::lease(1, b as u32, update_id.as_bytes()) {
                            Ok(()) => 0,
                            Err(e) => e,
                        }
                    }
                    Err(e) => e,
                }
            }
        }
        abi::SYS_BUNDLE_SET_ACTIVE => {
            if !crate::security::current().is_root() {
                EPERM
            } else {
                match crate::bundle::syscalls::set_active(a as u32) {
                    Ok(()) => 0,
                    Err(e) => e,
                }
            }
        }
        abi::SYS_BUNDLE_SET_RUNTIME_BINDING => {
            // a=app id；b=u32 数组；c=count。
            if !crate::security::current().is_root() {
                EPERM
            } else if c > 32 {
                EINVAL
            } else {
                let mut raw = [0u8; 32 * 4];
                let bytes = c as usize * 4;
                if bytes > 0 && copy_from_user(b, &mut raw[..bytes]).is_err() {
                    EFAULT
                } else {
                    let mut ids = alloc::vec::Vec::with_capacity(c as usize);
                    for index in 0..c as usize {
                        let at = index * 4;
                        ids.push(u32::from_le_bytes([
                            raw[at],
                            raw[at + 1],
                            raw[at + 2],
                            raw[at + 3],
                        ]));
                    }
                    match crate::bundle::syscalls::set_runtime_binding(a as u32, &ids) {
                        Ok(()) => 0,
                        Err(e) => e,
                    }
                }
            }
        }
        abi::SYS_BUNDLE_SET_FLAGS => {
            // a=实例 id；b=mask；c=value。仅 root 可改全局 bundle 标志位。
            if !crate::security::current().is_root() {
                EPERM
            } else {
                match crate::bundle::syscalls::set_flags(a as u32, b as u32, c as u32) {
                    Ok(()) => 0,
                    Err(e) => e,
                }
            }
        }
        abi::SYS_BUNDLE_PREPARE => {
            // a=manifest 路径；返回 token。fpmd 优先，服务不在时回退内核引擎。
            match read_path(a) {
                Ok(p) => match crate::bundle::syscalls::prepare_via_service(p.as_bytes()) {
                    Ok(token) => token as i32,
                    Err(e) => e,
                },
                Err(e) => e,
            }
        }
        abi::SYS_BUNDLE_COMMIT => {
            // a=token；b=final_path 指针；返回新实例 id。
            match read_path(b) {
                Ok(p) => match crate::bundle::syscalls::commit_via_service(a, p.as_bytes()) {
                    Ok(id) => id as i32,
                    Err(e) => e,
                },
                Err(e) => e,
            }
        }
        abi::SYS_BUNDLE_INSTALL_SYSTEM => {
            // a=manifest 路径；返回实例 id。授权（PID 1 或升级租约）由 fpmd 判定，
            // 内核只透传调用者 pid（不可由用户伪造）。
            match read_path(a) {
                Ok(p) => match crate::bundle::syscalls::install_system(
                    p.as_bytes(),
                    sched::current_pid(),
                ) {
                    Ok(id) => id as i32,
                    Err(e) => e,
                },
                Err(e) => e,
            }
        }
        abi::SYS_BUNDLE_INSTALL_SYSTEM_INDEX => {
            // a=索引路径（/Config/manifests/system.jsonl）；返回登记条数。
            match read_path(a) {
                Ok(p) => match crate::bundle::syscalls::install_system_index(
                    p.as_bytes(),
                    sched::current_pid(),
                ) {
                    Ok(count) => count as i32,
                    Err(e) => e,
                },
                Err(e) => e,
            }
        }
        abi::SYS_BUNDLE_VERIFY => {
            // a=实例 id；b=out 指针（接收 VerifyResult 字节）。
            let bytes = crate::bundle::syscalls::verify_bundle(a as u32);
            if check_user_ptr(b, bytes.len() as u64).is_err() || copy_to_user(b, &bytes).is_err() {
                EFAULT
            } else {
                bytes.len() as i32
            }
        }
        _ => {
            // 诊断：未实现的号（调用方可能在死循环里重试它）。
            ENOSYS_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            ENOSYS_LAST.store(nr, core::sync::atomic::Ordering::Relaxed);
            ENOSYS
        }
    };
    // Preserve negative errno values across the 64-bit syscall ABI.
    (ret as i64) as u64
}

/// FUTEX_WAIT 的 timeout 是**相对** timespec；FUTEX_WAIT_BITSET 是**绝对** timespec
/// （带 FUTEX_CLOCK_REALTIME 时绝对值为实时钟）。统一换算成单调绝对纳秒。
/// 返回 `Ok(0)` 表示调用方没给 timeout（永久等待）。
fn futex_timeout_deadline(ptr: u64, absolute: bool, realtime: bool) -> Result<u64, i32> {
    if ptr == 0 {
        return Ok(0);
    }
    if check_user_ptr(ptr, 16).is_err() {
        return Err(EFAULT);
    }
    let mut raw = [0u8; 16];
    if copy_from_user(ptr, &mut raw).is_err() {
        return Err(EFAULT);
    }
    let sec = i64::from_ne_bytes(raw[0..8].try_into().unwrap());
    let nsec = i64::from_ne_bytes(raw[8..16].try_into().unwrap());
    if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
        return Err(EINVAL);
    }
    let ns = (sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(nsec as u64);
    let now = crate::time::now_ns();
    if !absolute {
        return Ok(now.saturating_add(ns));
    }
    if !realtime {
        return Ok(ns);
    }
    // 实时钟绝对值 → 单调绝对纳秒：按「目标 - 当前实时」折算偏移。
    let (rs, rn) = crate::time::realtime_now();
    let rt_now = rs.saturating_mul(1_000_000_000).saturating_add(rn);
    Ok(now.saturating_add(ns.saturating_sub(rt_now)))
}

/// 结束一次带超时的 futex 等待（被唤醒后重放进来的出口）。
/// 截止点必须清零：否则下一次 FUTEX_WAIT（可能是别的地址）会继承旧截止。
fn futex_clear_deadline(pid: u32) {
    let tid = sched::current_tid();
    let mut procs = process::table_locked();
    if let Some(thread) = procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
    {
        thread.futex_deadline_ns = 0;
    }
}

/// Minimal private futex implementation for threads in one FormaOS process.
/// Waiting syscalls are restarted after wakeup so the userspace atomic word is
/// rechecked by the caller, matching the normal futex spurious-wakeup model.
fn sys_futex(addr: u64, op: i32, expected: i32, timeout_or_requeue: u64, addr2: u64, bitset: u64) -> i32 {
    const FUTEX_WAIT: i32 = 0;
    const FUTEX_WAKE: i32 = 1;
    const FUTEX_REQUEUE: i32 = 3;
    const FUTEX_WAIT_BITSET: i32 = 9;
    const FUTEX_WAKE_BITSET: i32 = 10;
    const FUTEX_PRIVATE_FLAG: i32 = 128;
    const FUTEX_CLOCK_REALTIME: i32 = 256;
    const FUTEX_BITSET_MATCH_ANY: u32 = u32::MAX;
    let operation = op & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
    if addr == 0 || check_user_ptr(addr, 4).is_err() {
        return EFAULT;
    }
    let pid = sched::current_pid();
    match operation {
        FUTEX_WAIT | FUTEX_WAIT_BITSET => {
            // Syscalls execute with the kernel page table active.  User
            // mappings are not mirrored there, so a direct dereference only
            // happened to work while user space used the old low layout.
            let mut raw = [0u8; core::mem::size_of::<i32>()];
            if copy_from_user(addr, &mut raw).is_err() {
                return EFAULT;
            }
            if i32::from_ne_bytes(raw) != expected {
                // 重放入口：用户字已被唤醒方改写，本次等待结束。
                futex_clear_deadline(pid);
                return EAGAIN;
            }
            let wait_bitset = if operation == FUTEX_WAIT {
                FUTEX_BITSET_MATCH_ANY
            } else {
                bitset as u32
            };
            if wait_bitset == 0 {
                return EINVAL;
            }
            // 超时参数：FUTEX_WAIT 相对、FUTEX_WAIT_BITSET 绝对（可带实时钟位）。
            let deadline_arg = match futex_timeout_deadline(
                timeout_or_requeue,
                operation == FUTEX_WAIT_BITSET,
                op & FUTEX_CLOCK_REALTIME != 0,
            ) {
                Ok(d) => d,
                Err(e) => return e,
            };
            let tid = sched::current_tid();
            let mut procs = process::table_locked();
            let proc = match procs.iter_mut().find(|p| p.pid == pid && p.is_alive()) {
                Some(proc) => proc,
                None => return ESRCH,
            };
            let thread = match proc.threads.iter_mut().find(|thread| thread.tid == tid) {
                Some(thread) => thread,
                None => return ESRCH,
            };
            // 重放必须沿用首个截止点：相对超时每次重放重新计时等于永不超时。
            let deadline = if thread.futex_deadline_ns != 0 {
                thread.futex_deadline_ns
            } else {
                deadline_arg
            };
            if deadline != 0 && crate::time::now_ns() >= deadline {
                thread.futex_deadline_ns = 0;
                thread.futex_addr = 0;
                thread.futex_bitset = FUTEX_BITSET_MATCH_ANY;
                return ETIMEDOUT;
            }
            let arm_deadline = if deadline == 0 {
                // 兜底（0005 §12.65）：用户字检查在表锁**外**（copy_from_user
                // 不能持锁做，#PF 会死锁），所以"检查 → 置 Blocked/登记
                // futex_addr"之间有一个窗口：唤醒方在这个窗口里改字并
                // FUTEX_WAKE，扫描条件（Blocked && futex_addr == addr）不成立
                // → 唤醒丢失。`deadline == 0`（park / Mutex / Condvar 的常态）
                // 原来**不装任何定时器**，一旦丢失就永久 Blocked。
                // 这里给无限等待也装 200ms 兜底：到期只是让 syscall 重放，
                // 重放先重读用户字（变了→EAGAIN，没变→继续睡并重新装），
                // 对用户可见语义不变（与 §12.35 端口读同策略）。
                const FUTEX_FALLBACK_NS: u64 = 200_000_000;
                crate::time::now_ns().saturating_add(FUTEX_FALLBACK_NS)
            } else {
                deadline
            };
            let arm = thread.sleep_until != arm_deadline;
            thread.futex_addr = addr;
            thread.futex_bitset = wait_bitset;
            thread.futex_deadline_ns = deadline;
            if arm {
                // Blocked 与定时器注册在同一次持锁内完成（无丢失唤醒窗口）。
                thread.state = process::ThreadState::Blocked;
                thread.sleep_until = arm_deadline;
                crate::timer::cancel_for(pid, tid);
                crate::timer::add(arm_deadline, pid, tid);
            }
            drop(procs);
            if arm {
                // tickless：把本核 one-shot 重臂到最近死线。
                crate::sched::arm_timer_deadline_ns(arm_deadline);
            }
            block_and_restart_syscall()
        }
        FUTEX_WAKE | FUTEX_WAKE_BITSET => {
            if expected < 0 {
                return EINVAL;
            }
            let wake_bitset = if operation == FUTEX_WAKE {
                FUTEX_BITSET_MATCH_ANY
            } else {
                bitset as u32
            };
            if wake_bitset == 0 {
                return EINVAL;
            }
            let me = crate::percpu::cpu_id();
            let mut woken = 0;
            let mut local_wake = false;
            let mut procs = process::table_locked();
            if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid && p.is_alive()) {
                for thread in proc.threads.iter_mut() {
                    if woken >= expected {
                        break;
                    }
                    if thread.state == process::ThreadState::Blocked
                        && thread.futex_addr == addr
                        && thread.futex_bitset & wake_bitset != 0
                    {
                        thread.futex_addr = 0;
                        thread.futex_bitset = FUTEX_BITSET_MATCH_ANY;
                        thread.state = process::ThreadState::Runnable;
                        // P4.5：唤醒入队目标核 + 跨核 IPI。
                        let prio = thread.priority.saturating_add(thread.prio_boost);
                        let target_cpu = thread.last_cpu as u32;
                        crate::sched::rq_enqueue_on(target_cpu, pid, thread.tid, prio, thread.vruntime);
                        if target_cpu == me {
                            local_wake = true;
                        } else {
                            crate::apic::send_ipi(target_cpu as u8);
                        }
                        woken += 1;
                    }
                }
            }
            drop(procs);
            // Only request a reschedule if a thread was woken on this CPU;
            // cross-CPU wakes are handled by the IPI.
            if local_wake {
                sched::schedule();
            }
            woken
        }
        FUTEX_REQUEUE => {
            if expected < 0 || addr2 == 0 || check_user_ptr(addr2, 4).is_err() {
                return EINVAL;
            }
            let requeue_count = usize::try_from(timeout_or_requeue).unwrap_or(usize::MAX);
            let me = crate::percpu::cpu_id();
            let mut woken = 0;
            let mut moved = 0;
            let mut local_wake = false;
            let mut procs = process::table_locked();
            if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid && p.is_alive()) {
                for thread in proc.threads.iter_mut() {
                    if thread.state != process::ThreadState::Blocked || thread.futex_addr != addr {
                        continue;
                    }
                    if woken < expected {
                        thread.futex_addr = 0;
                        thread.futex_bitset = FUTEX_BITSET_MATCH_ANY;
                        thread.state = process::ThreadState::Runnable;
                        let prio = thread.priority.saturating_add(thread.prio_boost);
                        let target_cpu = thread.last_cpu as u32;
                        crate::sched::rq_enqueue_on(target_cpu, pid, thread.tid, prio, thread.vruntime);
                        if target_cpu == me {
                            local_wake = true;
                        } else {
                            crate::apic::send_ipi(target_cpu as u8);
                        }
                        woken += 1;
                    } else if moved < requeue_count {
                        thread.futex_addr = addr2;
                        moved += 1;
                    } else {
                        break;
                    }
                }
            }
            drop(procs);
            if local_wake { sched::schedule(); }
            woken
        }
        _ => EINVAL,
    }
}
