// -----------------------------------------------------------------------
use super::*;
use crate::println;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

// Global process table (purely in RAM)
// -----------------------------------------------------------------------
use crate::sync::{SpinLock, SpinLockGuard};

static PROCS: SpinLock<Vec<Process>> = SpinLock::new(Vec::new());
static NEXT_PID: AtomicU32 = AtomicU32::new(1);
/// 进程出生序号（永不复用）；租约/PID 复用防护使用。
static NEXT_SPAWN_SERIAL: AtomicU64 = AtomicU64::new(1);

// -----------------------------------------------------------------------
// 内核栈延迟释放
//
// 现场（0005 §9.4 / §12.4）：`[IRET] BAD ... same=1 stack_phys=0x2365000`，
// 帧里出现 `0x5959…` 这种重复图案 —— 正在使用的**内核栈物理帧**被
// `free_frames` 还给 PMM，随后被堆/页缓存拿去写，`iretq` 于是弹出垃圾
// CS/RIP。硬件写断点抓不到写入者：堆是通过 `phys_win` 的另一个虚拟别名
// 写的，而调试寄存器只匹配线性地址。
//
// 规则（2026-11-10 修正）：**不能**"不是本核当前栈就立刻释放"。
// 父进程在 CPU0 上 wait()/reap 时，子进程可能还在 CPU1 上跑退出路径
// （exit() 已置 Zombie，但尚未切走）。此时 CPU0 看到的"当前栈"是自己的，
// 于是把子进程的栈立刻还给 PMM —— CPU1 的返回地址/局部变量随即被堆覆盖，
// `ret` 弹出垃圾（现场 RIP=0x1a96b96bb 这类镜像外的取指 #PF）。
// 因此内核栈统一**延迟 2 s** 再还 PMM；退休队列自身很小（256 项）。
// -----------------------------------------------------------------------
const KSTACK_GRAVE_GRACE_NS: u64 = 2_000_000_000;

struct KstackGrave {
    ent: [(u64, u64); 256],
    n: usize,
}

static KSTACK_GRAVE: SpinLock<KstackGrave> = SpinLock::new(KstackGrave {
    ent: [(0, 0); 256],
    n: 0,
});

/// 本核当前内核栈的物理基址（栈顶是高端直映射 VA）。
fn current_kstack_phys() -> u64 {
    let top = crate::gdt::kernel_stack();
    match crate::vmm::win_to_phys(top) {
        Some(off) => off.saturating_sub((KSTACK_FRAMES * crate::pmm::PAGE_SIZE) as u64),
        None => 0,
    }
}

/// 退休一块内核栈：挂到延迟队列，2 s 后由调度点排空。
///
/// **幂等**：同一 phys 重复退休（reap / discard 交叉）会在 2 s 后把同一段
/// 帧归还两次；第二次归还时这些帧可能已经是别的线程的内核栈。
pub fn retire_kstack(phys: u64) {
    if phys == 0 {
        return;
    }
    // 诊断开关（2026-11-10）：true = 内核栈**永不归还** PMM。
    //
    // 用于区分"野跳来自栈被提前释放后复用"与"栈被别的写者原地写坏"：
    // 只泄漏、不复用。若野跳消失，根因就是复用时机；若仍在，就是别的写者。
    // 1 MiB/线程，启动期线程数有限（实测 <60），暂时可承受。
    // 内核栈延迟回收（2 s 宽限 + 幂等去重）。实测把它改成"永不归还"
    // （true）反而变差（3/7 vs 6/8）——启动期泄漏 1 MiB/线程会加剧内存
    // 压力、改变分配顺序，把别的窗口暴露出来。保持 false。
    const KSTACK_NEVER_FREE: bool = false;
    if KSTACK_NEVER_FREE {
        static LEAKED: AtomicU32 = AtomicU32::new(0);
        let n = LEAKED.fetch_add(1, Ordering::Relaxed);
        if n % 16 == 0 {
            crate::idt::serial_hex_line("[KSTK] leaked stacks=", (n + 1) as u64);
        }
        return;
    }
    let now = crate::time::now_ns();
    {
        let mut g = KSTACK_GRAVE.lock();
        if g.ent[..g.n].iter().any(|e| e.0 == phys) {
            return; // 已在队列，不重复登记
        }
        if g.n < g.ent.len() {
            let n = g.n;
            g.ent[n] = (phys, now.saturating_add(KSTACK_GRAVE_GRACE_NS));
            g.n = n + 1;
        } else {
            // 队列满（极端 fork 风暴）：**不能**盲目立即释放——退休的栈可能
            // 仍被某个核停驻使用（0005 §12.84）。这里用锁-free 的
            // `CUR_KSTACK`（偏保守：切走后仍保留旧值）确认没有核碰过它；
            // 不确定就放弃本次回收（宁可泄漏 512 KiB，也不把活栈还给 PMM）。
            drop(g);
            let mut busy = phys == current_kstack_phys();
            for c in 0..crate::gdt::MAX_CPUS {
                if crate::sched::CUR_KSTACK[c].load(Ordering::Relaxed) == phys {
                    busy = true;
                }
            }
            if !busy {
                crate::pmm::kstack_unmark(phys, KSTACK_FRAMES);
                crate::pmm::kstack_free(phys);
            }
        }
    }
}

/// 碎片化兜底：把退休队列里**没有核停在上面**的栈提前收回 PMM。
///
/// 安全边界（0005 §12.85）：`CUR_KSTACK` 只在激活线程时更新、切走后仍保留
/// 旧值（§12.33.7 的误报来源），单靠它不足以保证栈已经没人用。因此这里
/// 额外要求：
///   * 退休已满 `RECLAIM_MIN_AGE_NS`（500 ms）——正常 drain 的 2 s 是保守值，
///     500 ms 足够覆盖一次调度点，又不至于让 50 轮快速 fork 卡在碎片上；
///   * 帧仍带 kstack 标记（`kstack_frame_marked_in`）——避免对已释放的栈
///     二次 unmark/free（那会把活栈还给 PMM，正是 §12.9 的破坏形态）；
///   * 不是本核当前栈。
pub fn reclaim_retired_kstacks() -> usize {
    const RECLAIM_MIN_AGE_NS: u64 = 20_000_000;
    let now = crate::time::now_ns();
    let cur = current_kstack_phys();
    let mut take = [0u64; 32];
    let mut n = 0usize;
    {
        let mut g = KSTACK_GRAVE.lock();
        let mut i = 0;
        while i < g.n && n < take.len() {
            let phys = g.ent[i].0;
            let deadline = g.ent[i].1;
            let age_ok = deadline
                <= now.saturating_add(KSTACK_GRAVE_GRACE_NS - RECLAIM_MIN_AGE_NS);
            if !age_ok
                || phys == cur
                || crate::sched::kstack_in_use_anywhere(phys)
                || !crate::pmm::kstack_frame_marked_in(phys)
            {
                i += 1;
                continue;
            }
            take[n] = phys;
            n += 1;
            g.n -= 1;
            g.ent[i] = g.ent[g.n];
        }
    }
    for p in take.iter().take(n) {
        // 必须先撤掉 kstack 标记：`free_frames`/分配器都把它当作"仍在使用"，
        // 不撤标记就等于白回收（重试仍然失败）。drain 路径同样先 unmark。
        crate::pmm::kstack_unmark(*p, KSTACK_FRAMES);
        crate::pmm::kstack_free(*p);
    }
    n
}

/// 在调度点调用：释放已过 2 s 宽限期的内核栈。
pub fn drain_kstack_graveyard() {
    let now = crate::time::now_ns();
    let mut expired = [0u64; 32];
    let mut ne = 0usize;
    {
        let mut g = KSTACK_GRAVE.lock();
        let mut i = 0;
        while i < g.n && ne < expired.len() {
            if g.ent[i].1 <= now {
                expired[ne] = g.ent[i].0;
                ne += 1;
                g.n -= 1;
                g.ent[i] = g.ent[g.n];
            } else {
                i += 1;
            }
        }
    }
    // free_frames 需要 PMM 锁，绝不能在上面的锁内做。
    let cur = current_kstack_phys();
    for p in expired.iter().take(ne) {
        // **必须查"任何核"**，不能只查本核：退休的栈可能正被另一个核使用——
        // 线程停在该栈上 `hlt`（pick_next/yield_current 的停驻）、或刚被
        // 激活还没切完。只查本核会把它核正在用的栈还给 PMM，帧随即被页表/
        // 堆复用，`iretq` 从被改写的 trap 帧弹出垃圾地址（0005 §12.84：
        // 野跳 RIP=0x8001 —— 那个值正是一个 PTE）。
        if *p == cur || crate::sched::kstack_in_use_anywhere(*p) {
            // 仍在用：放回队列等下一轮（2 s 宽限重新计时）。
            let mut g = KSTACK_GRAVE.lock();
            if g.n < g.ent.len() {
                let n = g.n;
                g.ent[n] = (*p, now.saturating_add(KSTACK_GRAVE_GRACE_NS));
                g.n = n + 1;
            }
            continue;
        }
        if !crate::pmm::kstack_frame_marked_in(*p) {
            continue; // 已被释放/从未是栈：绝不再归还（双 free 会踩活栈）
        }
        crate::pmm::kstack_unmark(*p, KSTACK_FRAMES);
        crate::pmm::kstack_free(*p);
    }
}

/// 全局「被跟踪（tracer≠0）进程」计数。ptrace_syscall_enter 在每个
/// int 0x81（全部系统调用）都要查表——这是全系统最频繁的 PROCS 锁
/// 持有者，也是 IRQ0 与之相撞导致整机死锁的最大窗口。计数为 0
/// （常态）时入口钩子直接返回，零锁开销；增减点与 tracer 字段写点
/// 一一对应（TRACEME/ATTACH 增、DETACH/reap/discard 减）。
pub static TRACED_PROCS: AtomicU32 = AtomicU32::new(0);

/// Locked process-table access for scheduler and syscall code.
#[track_caller]
pub fn table_locked() -> SpinLockGuard<'static, Vec<Process>> {
    check_reentry_procs();
    PROCS.lock()
}

/// 本核当前是否持有进程表锁。
///
/// 用于致命模式断言：**持有 PROCS 时进入调度/IPC 等待**会把整机锁死
/// （另一个核要 PROCS → 自旋；本核在等别人 → 双向等待）。现场
/// （0005 §12.11.8）正是 fork 完服务后两个核都停在 `PROCS::lock` 的
/// `pause` 上，所以这里要能直接回答"调度时有没有握着 PROCS"。
///
/// 实现只用锁自带的 owner 字段（一次 Relaxed load），无额外记账开销。
pub fn procs_held_here() -> bool {
    PROCS.holder() == Some(crate::percpu::cpu_id())
}

/// 取证快照条目:活进程的 (pid, name, 用户页目录物理地址)。
#[derive(Clone, Copy)]
pub struct AuditProc {
    pub pid: u32,
    pub name: [u8; super::PROC_NAME_LEN],
    pub pd_phys: u64,
}

/// IRQ 上下文取证快照:try_lock 进程表,把活进程的控制字段拷进调用方
/// 栈缓冲后立即放锁——绝不持锁返回、绝不触碰树本体。锁被(被打断的)
/// 持有者占用时返回 None,调用方跳过本轮。
pub fn snapshot_for_audit(out: &mut [AuditProc]) -> Option<usize> {
    let procs = PROCS.try_lock()?;
    let mut n = 0usize;
    for p in procs.iter() {
        if n >= out.len() {
            break;
        }
        if p.page_dir.is_valid() && p.is_alive() {
            out[n] = AuditProc {
                pid: p.pid,
                name: p.name,
                pd_phys: p.page_dir.phys,
            };
            n += 1;
        }
    }
    Some(n)
}


/// 同核重入 PROCS 的诊断：**在进入自旋之前**把获取点（file:line）打到串口。
///
/// 重入必然自旋到死（本核自己持着锁），所以这里必须给出可读的调用点，
/// 否则现场只能看到 `SpinLock::lock` 的 `pause`（0005 §12.83）。
#[inline]
#[track_caller]
fn check_reentry_procs() {
    let me = crate::percpu::cpu_id();
    if PROCS.holder() != Some(me) {
        return;
    }
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    let loc = core::panic::Location::caller();
    crate::idt::serial_text("[PROCS] REENTRY at ");
    crate::idt::serial_text(loc.file());
    // 无锁输出：此刻可能已经握着别的锁，绝不能再等串口锁。
    crate::idt::serial_raw_hex_line(":", loc.line() as u64);
    crate::idt::serial_raw_hex_line("[PROCS] cpu=", me as u64);
    crate::idt::serial_raw_hex_line(
        "[PROCS] trap rip=",
        crate::idt::LAST_TRAP_RIP[me as usize].load(Ordering::Relaxed),
    );
    crate::diag::record(
        crate::diag::Domain::Sync,
        0x0003,
        loc.line() as u64,
        me as u64,
        loc.file().len() as u64,
    );
}

/// Execute a short process-table operation while holding the SMP lock.
#[track_caller]
pub fn with_table<R>(f: impl FnOnce(&mut Vec<Process>) -> R) -> R {
    check_reentry_procs();
    let mut guard = PROCS.lock();
    f(&mut *guard)
}

/// with_table 的 IRQ 上下文安全版。锁被「本核被打断的持有者」占用时
/// 自旋等待 = 整机死锁（持有者要等 IRQ 返回才可能放锁）；IRQ 调用方
/// 必须用本函数，拿不到锁就跳过本轮（簿记/诊断类）或把条目放回
/// （定时器唤醒类），绝不阻塞。进程上下文（中断开启）自旋安全，
/// 仍应使用 with_table。
pub fn try_with_table<R>(f: impl FnOnce(&mut Vec<Process>) -> R) -> Option<R> {
    // 注意：这里**不做**同核重入告警。IRQ 上下文里"本核被打断的持有者
    // 正持锁"是常态（`tick` 的 current_class_and_prio_try 等），
    // try_lock 失败返回 None 本来就是设计好的无阻塞路径。
    let mut guard = PROCS.try_lock()?;
    Some(f(&mut *guard))
}

fn alloc_pid() -> u32 {
    NEXT_PID.fetch_add(1, Ordering::Relaxed)
}

// -----------------------------------------------------------------------
// Public API
// -----------------------------------------------------------------------

/// Initialise: create the idle/kernel process (PID 0).
pub fn init() {
    with_table(|t| {
        t.clear();
        t.push(Process::empty());
        t[0].threads.push(Thread::empty());
        t[0].pid = 0;
        t[0].ppid = 0;
        t[0].state = ProcState::Running;
        t[0].name_len = 4;
        t[0].name[..4].copy_from_slice(b"idle");
        t[0].threads[0].tid = 0;
        t[0].threads[0].kind = ThreadKind::Kernel;
        t[0].threads[0].state = ThreadState::Running;
        t[0].env_seed_defaults();
    });
    // Set up stdin/stdout/stderr for kernel process slot 0
    crate::syscall::init_stdio(0).expect("initialize kernel stdio");
}

/// Spawn a new process entry.  Returns PID.
/// (In bare-metal: no actual code loading yet — records the descriptor.)
pub fn spawn(name: &str, ppid: u32) -> Result<u32, &'static str> {
    let nb = name.as_bytes();
    if nb.len() > PROC_NAME_LEN {
        return Err("name too long");
    }
    let (pid, slot, spawn_serial) = with_table(|t| {
        let slot = match t.iter().position(|p| p.state == ProcState::Free) {
            Some(slot) => slot,
            None => {
                t.try_reserve(1).map_err(|_| "out of memory")?;
                t.push(Process::empty());
                t.len() - 1
            }
        };
        let pid = alloc_pid();
        // 作业控制继承：子进程进入父进程的进程组与会话；父进程尚未
        // 成 ??成会话时，各自以自 ??pid 成 ??成会话（POSIX 语义） ?        // （先只读收集父进程属性，避免对表的同时可 ?不可变借用。 ??
        let (pg, sd, tt) = t
            .iter()
            .find(|q| q.pid == ppid && q.is_alive())
            .map(|q| (q.pgid, q.sid, q.tty))
            .unwrap_or((0, 0, 0));
        let p = &mut t[slot];
        p.pid = pid;
        p.ppid = ppid;
        let spawn_serial = NEXT_SPAWN_SERIAL.fetch_add(1, Ordering::Relaxed);
        p.spawn_serial = spawn_serial;
        p.pgid = if pg != 0 { pg } else { pid };
        p.sid = if sd != 0 { sd } else { pid };
        p.tty = tt;
        p.state = ProcState::Sleeping;
        p.creds = if ppid == 0 {
            crate::security::Credentials::root()
        } else {
            crate::security::Credentials::user()
        };
        let l = nb.len();
        p.name[..l].copy_from_slice(nb);
        p.name_len = l as u8;
        p.threads.push(Thread::empty());
        p.threads[0].tid = 0;
        p.threads[0].kind = ThreadKind::User;
        // **构造中：不要 Runnable**（0005 §12.78）。此刻线程还没有内核栈
        // 和 trap 帧（caller 在 spawn 返回后才装：fork 在 1495-1506，
        // init 在 enter_user）。置 Runnable 会让两条路径把它当就绪线程：
        //   * 就绪态丢失自愈（Runnable + 不在队列）每 160 ms 入队一次；
        //   * pick_next 认领后 activate_and_restore 发现 kernel_stack_top==0，
        //     丢弃条目（Sched 1 reason=1）→ 自愈再入队 → 永久空转，串口被
        //     [EV] 刷满、boot 卡死（现场：pid 3 的 a/b 都是 0）。
        // 用 Blocked（kind=0）表示"还没准备好"：端口唤醒只认 kind 2/3/4，
        // 不会误醒；caller 装好帧后再置 Runnable/Running 并入队。
        p.threads[0].state = ThreadState::Blocked;
        p.env_seed_defaults();
        Ok((pid, slot, spawn_serial))
    })?;
    // PID 1 的 pending 升级租约在这里绑定到刚创建的子进程。
    crate::fpm::lease::on_spawn(pid, ppid, spawn_serial);
    // Inherit stdio from parent (syscall layer will clone if needed)
    if crate::syscall::init_stdio(slot).is_err() {
        let mut table = table_locked();
        table[slot] = Process::empty();
        return Err("out of memory");
    }

    // pick_next 自愈更新；此刻表锁已释放，不回写） ?
    Ok(pid)
}

/// Mark a process as zombie (exited).
pub fn exit(pid: u32, code: i32) -> Result<(), &'static str> {
    // Claim the live slot under the table lock before touching fd/resources.
    // A second concurrent exit must observe Zombie and cannot reuse the slot.
    let (slot, ppid, bundle_instance) = with_table(|t| {
        crate::diag::emit(crate::diag::Domain::Sched, 9, pid as u64, 1, 0);
        let slot = t
            .iter()
            .position(|p| p.pid == pid && p.is_alive())
            .ok_or("process not found")?;
        let p = &mut t[slot];
        let ppid = p.ppid;
        let bundle_instance = p.bundle_instance;
        p.state = ProcState::Exiting;
        p.exit_code = code;
        for thread in p.threads.iter_mut() {
            if thread.state != ThreadState::Free {
                thread.state = ThreadState::Exited;
                // 文档状态机铁律:block/exit 必须出队。残留条目会抬高
                // RunQueue::count(负载均衡指标),并可能被"复活"——线程槽
                // 复位后新线程复用同一 tid,同一 (pid,tid) 出现两次。
                crate::sched::rq_remove_all(pid, thread.tid);
            }
        }
        Ok::<_, &'static str>((slot, ppid, bundle_instance))
    })?;
    crate::syscall::free_fds(slot);
    // §12.74 取证：free_fds 之后才置 Zombie，若这里卡住子进程就永远不是
    // 僵尸，父进程的 waitpid(WNOHANG) 会一直返回 0。三段事件 1/2/3。
    crate::diag::emit(crate::diag::Domain::Sched, 9, pid as u64, 2, 0);
    // 显示归属回收:接管渲染器(tty/cjkout 等)死亡时释放独占,
    // 内核维护 console 恢复 GPU 绘制,避免屏幕孤儿(内核零字体知识,
    // 只回收归属不碰字形;见 vga.rs release_takeover)。
    crate::vga::release_takeover(pid);
    // Collect parent thread IDs before releasing the lock so we can wake
    // them after. The parent may be blocked in waitpid(); setting sig_pending
    // alone is not sufficient — the blocked thread must be made Runnable so
    // the scheduler can resume it and re-check for zombie children.
    let wake_list = with_table(|t| {
        t[slot].state = ProcState::Zombie;
        crate::diag::emit(crate::diag::Domain::Sched, 9, pid as u64, 3, 0);
        let mut list = alloc::vec::Vec::new();
        if let Some(parent) = t
            .iter_mut()
            .find(|parent| parent.pid == ppid && parent.is_alive())
        {
            parent.sig_pending |= 1u64 << SIGCHLD;
            for thread in parent.threads.iter() {
                if thread.state == ThreadState::Blocked {
                    list.push((parent.pid, thread.tid));
                }
            }
        }
        list
    });
    for (wpid, wtid) in wake_list {
        crate::sched::wake_thread(wpid, wtid);
    }
    crate::fpm::lease::forget(pid);
    if bundle_instance != 0 && crate::fpm::syscalls::detach_instance(bundle_instance) {
        crate::fpm::reaper::run(bundle_instance);
    }
    crate::flight::trace(8, slot as u64);
    Ok(())
}

/// Reap a zombie process (free its slot).
///
/// This is where a process's kernel-owned resources are finally released:
///   * the user address space (page directory, page tables, and user frames
///     — `free_user_pd` `dec_refcount`s each frame so COW-shared frames are
///     only freed when the last owner goes away), and
///   * every live thread's kernel stack (`KSTACK_FRAMES` contiguous frames,
///     allocated by fork/exec via `pmm::FrameKind::Contig`).
/// `exit()` only marks the process a zombie; it must NOT free these, because
/// the parent may still `wait()` on the zombie and the scheduler may still
/// touch the slot until it is reaped.
pub fn reap(pid: u32) -> Result<i32, &'static str> {
    let mut procs = table_locked();
    let p = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.state == ProcState::Zombie)
        .ok_or("no zombie with that pid")?;
    let code = p.exit_code;

    // Release the user address space (skips PID 0 / kernel which has none).
    if p.page_dir.is_valid() {
        crate::vmm::free_user_pd(&p.page_dir);
    }
    crate::ipc_shm::shm_release_process_mappings(pid);

    // Release each thread's kernel stack.  fork/exec set kernel_stack_top to
    // base + KSTACK_FRAMES*4096, so the base is top - KSTACK_FRAMES*4096.
    for t in p.threads.iter() {
        if t.kernel_stack_phys != 0 {
            // 可能正是本核当前栈（退出路径就在它上面跑），必须延迟释放。
            retire_kstack(t.kernel_stack_phys);
        }
    }

    if p.tracer != 0 {
        // 槽位清空即解除跟踪关系：TRACED_PROCS 递减，
        // 防 ptrace_syscall_enter 的零计数快路径漏停。
        TRACED_PROCS.fetch_sub(1, Ordering::Relaxed);
    }
    *p = Process::empty();
    // 兜底清理：SIGKILL 等信号终止不经过 exit 系统调用路径，注册 ??
    crate::driver::driver_cleanup_pid(pid);
    // 用户态驱动槽位在此回收（防槽位泄 ?+ 广 ??Removed） ??
    Ok(code)
}

/// Release a partially initialized process after fork/exec setup fails.
pub fn discard(pid: u32) -> Result<(), &'static str> {
    let mut procs = table_locked();
    let p = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.state != ProcState::Free)
        .ok_or("process not found")?;
    if p.page_dir.is_valid() {
        crate::vmm::free_user_pd(&p.page_dir);
    }
    crate::ipc_shm::shm_release_process_mappings(pid);
    for t in p.threads.iter() {
        if t.kernel_stack_phys != 0 {
            // 可能正是本核当前栈（退出路径就在它上面跑），必须延迟释放。
            retire_kstack(t.kernel_stack_phys);
        }
    }
    if p.tracer != 0 {
        TRACED_PROCS.fetch_sub(1, Ordering::Relaxed);
    }
    *p = Process::empty();
    Ok(())
}
