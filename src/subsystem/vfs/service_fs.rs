// src/subsystem/vfs/service_fs.rs — /dev 与 /sys 的共享内存转发通道
//
// 设计（POSIX 兼容层）：程序访问 /dev、/sys 时不再走真实文件系统，而是
// 由内核把请求经 DSM 共享内存通道转发给对应的用户态服务进程：
//   /dev → devmgr（设备服务管理器）
//   /sys → sysmgr（系统服务管理器）
// 服务进程启动时创建共享对象（devmgr-io / sysmgr-io），并通过
// SYS_SVC_REGISTER 把句柄显式上报给内核；内核存入固定槽位（不按名字
// 查找），查到物理帧后用 phys_win 直接读写同一页，形成 SPSC 请求/响应环。
//
// 同步语义：每次请求串行（提交 → 等 done → 读响应），与 VFS 的同步
// 文件操作一致。等待期间 HLT 让出 CPU（tick 唤醒），服务进程在普通
// 调度下轮询处理，天然无锁。
//
// 槽布局（256B/槽，1 页 = 16B 头 + 15 槽）：
//   请求: [0]op u8 [1..129]path [129..137]offset u64 [137..139]len u16
//   响应: [139..143]err i32 [143..151]size u64 [151..155]is_dir u32
//          [155..157]mode u16 [157..165]ctime u64 [165..173]mtime u64
//          [173..175]dlen u16 [175..255]data(80B)

use crate::vmm;
use crate::vfs::Errno;

/// 固定通道槽位（服务进程经 SYS_SVC_REGISTER 上报句柄，内核不按名查找）。
pub use forma_abi::ipc::{SVC_DEV, SVC_SYS, SVC_CTL, SVC_CHANNELS};

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
static CHAN_SHM: [AtomicU64; SVC_CHANNELS] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
/// 每通道最近一次提交的请求号（0 = 无未完成）。重试只检查不重提交。
static LAST_HEAD: [AtomicU32; SVC_CHANNELS] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
/// ????????????? tick???????????????
/// ??????? rip-2 ?????????
static LAST_TICK: [AtomicU64; SVC_CHANNELS] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
/// ???????tick ??PIT ~1000Hz ? 500 = 0.5s??
const SVC_TIMEOUT_TICKS: u64 = 500;

/// 服务进程注册通道句柄（SYS_SVC_REGISTER 内核入口调用）。
pub fn register_channel(which: usize, shm: u64) -> bool {
    if which >= SVC_CHANNELS || shm == 0 {
        return false;
    }
    CHAN_SHM[which].store(shm, Ordering::Relaxed);
    true
}

/// 通道是否已就绪（服务已注册且共享对象有页）。
pub fn channel_ready(which: usize) -> bool {
    if which >= SVC_CHANNELS {
        return false;
    }
    let shm = CHAN_SHM[which].load(Ordering::Relaxed);
    shm != 0 && vmm::anon_shm_pages(shm) >= 1
}

/// 取通道句柄（SYS_SVC_QUERY 内核入口调用；0 = 未注册）。
pub fn channel_handle(which: usize) -> u64 {
    if which >= SVC_CHANNELS {
        return 0;
    }
    CHAN_SHM[which].load(Ordering::Relaxed)
}

fn channel_base(which: usize) -> Option<*mut u8> {
    if which >= SVC_CHANNELS {
        return None;
    }
    let shm = CHAN_SHM[which].load(Ordering::Relaxed);
    if shm == 0 || vmm::anon_shm_pages(shm) < 1 {
        return None;
    }
    let phys = match vmm::anon_shm_frame_lookup(shm, 0) {
        Some(p) => p,
        None => {
            crate::idt::serial_hex_line("[SVC] chan-framemiss which=", which as u64);
            crate::idt::serial_hex_line(" shm=", shm);
            return None;
        }
    };
    // 必须用高端物理映射：rpc 在用户进程页表上下文执行，phys_win 的低
    // 1 GiB identity 快捷在当前 CR3 下不可用（会写到用户页表无映射的
    // 低地址，被 #PF 兜底成错误匿名页），devmgr/sysmgr 侧读不到请求。
    Some(unsafe { vmm::phys_win_high(phys) })
}

pub use forma_abi::ipc::SvcStat;

// op 码
pub use forma_abi::ipc::OP_EXISTS;
pub use forma_abi::ipc::OP_STAT;
pub use forma_abi::ipc::OP_READ;
pub use forma_abi::ipc::OP_READDIR;
pub use forma_abi::ipc::OP_IS_DIR;
/// open 专用：一次 rpc 合并 exists+is_dir（open 内不再有多个 rpc 调用点，
/// 避免等待重启后各调用点互相踩 LAST_HEAD 死循环）。
pub use forma_abi::ipc::OP_OPEN;
pub use forma_abi::ipc::OP_WRITE;

use forma_abi::ipc::HEADER;
use forma_abi::ipc::SLOT;
use forma_abi::ipc::RING_CAP; // 15
use forma_abi::ipc::PATH_LEN;
pub use forma_abi::ipc::RSP_DATA_MAX;

// 槽内偏移
use forma_abi::ipc::REQ_OP;
use forma_abi::ipc::REQ_PATH;
use forma_abi::ipc::REQ_OFF;
use forma_abi::ipc::REQ_LEN;
use forma_abi::ipc::RSP_ERR;
use forma_abi::ipc::RSP_SIZE;
use forma_abi::ipc::RSP_ISDIR;
use forma_abi::ipc::RSP_MODE;
use forma_abi::ipc::RSP_CTIME;
use forma_abi::ipc::RSP_MTIME;
use forma_abi::ipc::RSP_DLEN;
use forma_abi::ipc::RSP_DATA;

/// 发起一次转发请求。
///
/// 等待语义：提交请求后，在 rpc 内循环等待 done 推进（睡 1 tick + 让出
/// CPU，tick/IPI 唤醒后从 yield_current 返回继续执行），服务进程在普通
/// 调度下轮询消费并写响应。**绝不回退 RIP 重启整个 syscall**——重启会
/// 让含多个 rpc 调用点的 syscall（getdents/stat 等）从入口重跑，各调用
/// 点重跑时互相踩 LAST_HEAD，且 sleep_restart 返回的 EIO 会被调用方
/// （svc_is_dir 的 unwrap_or(false) 等）当作真实失败提前终止。
/// 假设：每个通道同一时刻只有一位提交者（当前系统：devfstest 独占验证）。
pub fn rpc(which: usize, op: u8, path: &[u8], offset: u64, out: &mut [u8]) -> Result<(SvcStat, usize), Errno> {
    let base = match channel_base(which) {
        Some(b) => b,
        None => return Err(Errno::ENOENT),
    };
    if path.len() >= PATH_LEN {
        return Err(Errno::ENAMETOOLONG);
    }
    unsafe {
        let mut spins = 0u32;
        loop {
            let h = core::ptr::read_volatile(base as *const u32);
            let tail = core::ptr::read_volatile(base.add(4) as *const u32);
            let done = core::ptr::read_volatile(base.add(8) as *const u32);
            let last = LAST_HEAD[which].load(core::sync::atomic::Ordering::Relaxed);
            if last != 0 {
                // 上次有提交。按请求内容区分是否属于当前 rpc 调用点：
                // 内容匹配 → 这是本调用点上次提交的请求，等它完成即读响应；
                // 不匹配 → 是其它调用点/旧请求，等它完成腾出后提交新的。
                let last_slot = base.add(HEADER + ((last as usize - 1) % RING_CAP) * SLOT);
                let last_op = core::ptr::read_volatile(last_slot.add(REQ_OP) as *const u8);
                let last_off = core::ptr::read_volatile(last_slot.add(REQ_OFF) as *const u64);
                let mut same = last_op == op && last_off == offset;
                if same {
                    let mut i = 0usize;
                    while i < path.len() && i < PATH_LEN {
                        if core::ptr::read_volatile(last_slot.add(REQ_PATH + i) as *const u8) != path[i] {
                            same = false;
                            break;
                        }
                        i += 1;
                    }
                    if same && i < PATH_LEN {
                        if core::ptr::read_volatile(last_slot.add(REQ_PATH + i) as *const u8) != 0 {
                            same = false;
                        }
                    }
                }
                if same {
                    if done < last {
                        // own request not done yet: wait (replay) for done to advance.
                        let t0 = LAST_TICK[which].load(core::sync::atomic::Ordering::Relaxed);
                        if crate::time::ticks().saturating_sub(t0) > SVC_TIMEOUT_TICKS {
                            LAST_HEAD[which].store(0, core::sync::atomic::Ordering::Relaxed);
                            return Err(Errno::EIO);
                        }
                        // 本请求尚未完成：阻塞等待 done 推进（睡 1 tick 让出）。
                        svc_wait(base, last, &mut spins)?;
                        continue;
                    }
                    LAST_HEAD[which].store(0, core::sync::atomic::Ordering::Relaxed);
                    return read_response(last_slot, out);
                }
                if done < last {
                    // 其它请求未完成：等它被消费（腾出空间），再提交本请求。
                    svc_wait(base, last, &mut spins)?;
                    continue;
                }
                // 旧请求已完成且内容不匹配：清掉 last，下一轮按新请求提交。
                LAST_HEAD[which].store(0, core::sync::atomic::Ordering::Relaxed);
                continue;
            }
            // ring 槽满：服务消费慢，等 tail 推进腾出空间。
            if h.wrapping_sub(tail) >= RING_CAP as u32 {
                svc_wait(base, tail.wrapping_add(1), &mut spins)?;
                continue;
            }
            let slot = base.add(HEADER + (h as usize % RING_CAP) * SLOT);
            core::ptr::write_bytes(slot, 0, SLOT);
            core::ptr::write_volatile(slot.add(REQ_OP) as *mut u8, op);
            core::ptr::copy_nonoverlapping(path.as_ptr(), slot.add(REQ_PATH), path.len());
            core::ptr::write_volatile(slot.add(REQ_OFF) as *mut u64, offset);
            core::ptr::write_volatile(slot.add(REQ_LEN) as *mut u16, out.len().min(RSP_DATA_MAX) as u16);
            // 提交
            core::ptr::write_volatile(base as *mut u32, h.wrapping_add(1));
            LAST_HEAD[which].store(h.wrapping_add(1), core::sync::atomic::Ordering::Relaxed);
            LAST_TICK[which].store(crate::time::ticks(), core::sync::atomic::Ordering::Relaxed);
            // 阻塞等待本请求完成，再读响应。
            svc_wait(base, h.wrapping_add(1), &mut spins)?;
            LAST_HEAD[which].store(0, core::sync::atomic::Ordering::Relaxed);
            return read_response(slot, out);
        }
    }
}

/// 阻塞等待通道 done 推进到 >= target。
///
/// 睡 1 tick（定时器堆唤醒）并让出 CPU：tick 中断唤醒后从 yield_current
/// 返回本函数，循环重检 done。服务进程（devmgr/sysmgr）在普通调度下
/// 轮询消费请求并推进 done。与旧版 sleep_restart 不同：**不回退 RIP**，
/// syscall 不会重启，含多个 rpc 调用点的 syscall 不受影响。

unsafe fn svc_wait(base: *mut u8, target: u32, _spins: &mut u32) -> Result<(), Errno> {
    let done = core::ptr::read_volatile(base.add(8) as *const u32);
    if done >= target {
        return Ok(());
    }
    // Register a 1-tick timer wakeup before yielding: yield_current
    // marks us Blocked and removes us from the runqueue, and nothing
    // else would ever wake this thread. The tick wakeup makes us
    // Runnable again; the scheduler then irets our rewound frame.
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let deadline = crate::time::ticks().saturating_add(1);
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = deadline;
                t.state = crate::process::ThreadState::Blocked;
                // lock order 2->3: process table lock (level 2)
                // registers the timer (level 3) so no wakeup is lost.
                crate::timer::add(deadline, pid, tid);
            }
        }
    }
    if done >= target {
        // 竞态窗口:定时器已注册、线程已标 Blocked,但请求实际已完成。
        // 存量修复:此前直接返回 Ok 继续运行——线程带着 Blocked 状态和
        // 已挂的 1-tick 定时器跑;到期时 tick 把它置 Runnable 并入队
        // last_cpu,下一次抢占 pick_next 再入队 → 同一 (pid,tid) 双份
        // 队列项,另一核 steal 后两核同时执行同一线程(内核栈损坏)。
        // 修复:撤销定时器 + 出队 + 恢复 Running 状态。
        crate::timer::cancel_for(pid, tid);
        crate::sched::rq_remove_all(pid, tid);
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = 0;
                t.state = crate::process::ThreadState::Running;
            }
        }
        drop(procs);
        return Ok(());
    }
    // then yield. On resume the scheduler restores the trapframe
    // (iret to userland rip-2), so the whole syscall is replayed.
    // v4 used yield_current + continue here, but activate_and_restore
    // is noreturn into userland - it never returns to this function.
    let _nr = crate::syscall::block_and_restart_syscall();
    // idle wakeup: rip already rewound. Record the original syscall
    // number so trap_handler writes rax=nr and iret to rip-2; the
    // replayed syscall re-enters rpc with LAST_HEAD matching and
    // either reads the response or replays again until done/t/o.
    crate::syscall::set_replay_nr(_nr as u32);
    // Only the idle wakeup path (runqueue empty, no switch) reaches
    // here: rip is already rewound, so return EIO immediately and let
    // the call chain unwind to trap_handler which iret to rip-2.
    Err(Errno::EIO)
}

unsafe fn read_response(slot: *mut u8, out: &mut [u8]) -> Result<(SvcStat, usize), Errno> {
    let err = core::ptr::read_volatile(slot.add(RSP_ERR) as *const i32);
    if err != 0 {
        return Err(into_errno(err));
    }
    let size = core::ptr::read_volatile(slot.add(RSP_SIZE) as *const u64);
    let is_dir = core::ptr::read_volatile(slot.add(RSP_ISDIR) as *const u32) != 0;
    let mode = core::ptr::read_volatile(slot.add(RSP_MODE) as *const u16);
    let ctime = core::ptr::read_volatile(slot.add(RSP_CTIME) as *const u64);
    let mtime = core::ptr::read_volatile(slot.add(RSP_MTIME) as *const u64);
    let dlen = core::ptr::read_volatile(slot.add(RSP_DLEN) as *const u16) as usize;
    let st = SvcStat { size, is_dir, mode, ctime, mtime };
    let n = dlen.min(out.len());
    core::ptr::copy_nonoverlapping(slot.add(RSP_DATA), out.as_mut_ptr(), n);
    Ok((st, n))
}

fn into_errno(e: i32) -> Errno {
    match e {
        1 => Errno::ENOENT,
        2 => Errno::EACCES,
        3 => Errno::EIO,
        4 => Errno::ENOTDIR,
        5 => Errno::EISDIR,
        6 => Errno::EINVAL,
        7 => Errno::EROFS,
        8 => Errno::ENOSPC,
        _ => Errno::EIO,
    }
}
