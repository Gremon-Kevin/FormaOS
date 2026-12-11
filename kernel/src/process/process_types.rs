// src/process.rs：进程与线程表（仅驻留内存，不持久化）。

use crate::vmm::UserPageDir;
use crate::vmm::Vma;
use alloc::vec::Vec;

// DEFAULT_PATH 源自 build.rs 从 boot/image/image_config.json 的 variables.PATH 生成
// 并写入 OUT_DIR/image_defaults.rs。build-script 在本沙箱无法以非主身份执行，
// 因 OUT_DIR hash 不稳定，改为直接常量，取值与 image_config.json 保持一致。
pub const DEFAULT_PATH: &[u8] =
    b"/Apps/system/sh:/Apps/system/sysmgr:/Apps/system/zsh:/Apps/system/fpm:/Apps/system/devmgr:/Apps/system/sudo:/Apps/system/su:/Apps/system/diskutils:/Apps/system/coreutils:/Apps/system/shadow:/Apps/system/tools:/Apps/system/config:/Apps/system/tests";

// -----------------------------------------------------------------------
// Limits
// -----------------------------------------------------------------------
pub const PROC_NAME_LEN: usize = 64;
/// Number of signals (1..=NSIG-1 valid; index 0 unused, POSIX-style).
/// 64 位与 sig_pending/sig_blocked 的位图宽度一致：1..31 = 标准信号，
/// 32..63 = SIGRTMIN..SIGRTMAX（Linux 数值）。
pub const NSIG: usize = 64;

// -----------------------------------------------------------------------
// POSIX signal numbers (subset; Linux i386 values)
// -----------------------------------------------------------------------
pub const SIGKILL: u32 = 9; // cannot be caught or blocked
pub const SIGSEGV: u32 = 11;
/// 写无读端管道（POSIX：默认终止，忽略时 write 返回 EPIPE）。
pub const SIGPIPE: u32 = 13;
pub const SIGCHLD: u32 = 17;
pub const SIGCONT: u32 = 18;
pub const SIGSTOP: u32 = 19;
pub const SIGTSTP: u32 = 20;
pub const SIGXCPU: u32 = 24; // CPU time limit exceeded (RLIMIT_CPU soft)
pub const SIGXFSZ: u32 = 25; // file size limit exceeded (RLIMIT_FSIZE)
/// 实时信号区间（Linux 数值）：队列投递，不合并。
pub const SIGRTMIN: u32 = 32;
pub const SIGRTMAX: u32 = 63;

/// Handler value meaning "default action" (SIG_DFL).
pub const SIG_DFL: u64 = 0;
/// Handler value meaning "ignore" (SIG_IGN).
pub const SIG_IGN: u64 = 1;

// `siginfo_t.si_code` 取值（POSIX/Linux 数值；只覆盖我们产生的来源）。
pub const SI_USER: i16 = 0;
pub const SI_QUEUE: i16 = -1;
pub const SI_TIMER: i16 = -2;
pub const SI_MESGQ: i16 = -3;
pub const SI_ASYNCIO: i16 = -4;

/// 一次待投递信号的 `siginfo_t` 元数据。
///
/// 标准信号不排队（POSIX）：同号信号只保留最近一次携带的值，这与
/// `sigqueue` 对非实时信号的语义一致。`value` 是 `sigval` 的整数视图，
/// 指针视图由用户态按同一 8 字节解释。
#[derive(Clone, Copy)]
pub struct SigInfo {
    pub value: u64,
    /// `si_code`：SI_USER / SI_QUEUE / SI_TIMER / SI_MESGQ / SI_ASYNCIO。
    pub code: i16,
    /// `si_pid`：发送者 pid。
    pub sender: u32,
    /// `si_uid`：发送者 uid。
    pub uid: u32,
}

impl SigInfo {
    pub const fn user() -> Self {
        SigInfo { value: 0, code: SI_USER, sender: 0, uid: 0 }
    }
}

/// 实时信号队列项（SIGRTMIN..=SIGRTMAX）。标准信号仍只保留在
/// `sig_info[sig]`（同号合并），实时信号逐条排队。
#[derive(Clone, Copy)]
pub struct QueuedSignal {
    pub sig: u32,
    pub info: SigInfo,
}

/// Per-process environment block size (bytes).  Holds nul-terminated
/// `KEY=VALUE` entries packed back-to-back (envp style).  Inherited on
/// fork and preserved across exec (Unix semantics).
pub const ENV_BYTES: usize = 128 * 1024;
/// Per-process kernel-stack size in 4-KiB frames.
/// Must comfortably hold a trap frame and nested filesystem transaction
/// buffers used while servicing syscalls.
// RedoxFS metadata, directory, and mutation transactions have a deep call
// chain with several on-stack block buffers. The bootstrap path already needs
// 512 KiB for the same filesystem code; syscall stacks must provide the same
// headroom or ls/touch can corrupt the trap frame and triple-fault the VM.
//
// 2026-10-28：实测启动期（init fork/exec sysmgr 前后）会以随机 #GP/#PF 崩，
// 现场包括 memcpy 写 phys≈7.6 GiB（直接映射越界）与 iretq 弹垃圾 CS——
// 与"栈溢出踩坏相邻物理帧"的特征一致。128 KiB → 512 KiB（与上面注释要求
// 的 bootstrap 同档）。每线程多 384 KiB，10 线程 ≈ 4 MiB，可接受。
//
// 2026-11-04（0005 §12.33）：上面这次扩容当时**没有真正落地**（常量仍是
// 32 = 128 KiB，与注释矛盾）。最小启动链（只有 tty+login）在 smp>=2 下
// 崩溃的现场正是：内核栈里全是刚读进来的 CJK 字体数据，`ret` 弹出
// 0x2400e8032400e803 这种字体字节当返回地址。字体读取走 redoxfs +
// 窗口缓存，实测栈用量已 ≥113 KiB，128 KiB 只剩 ~15 KiB 余量，一次深
// 调用就溢出到相邻物理帧（另一线程的内核栈）。
// 现在按注释本意落到 512 KiB（128 帧），并把守卫检查接到 trap 入口。
// 2026-11-13（0005 §12.79）：52 轮 fork 的栈需求不能靠 1 MiB 连续段。
// `sigrepro` 第 6 轮 fork 失败时 `Mm 2` 现场是「空闲 100 MiB、最大连续段
// 仅 165 帧（660 KiB）」——碎片化把 256 帧（1 MiB）的请求打死了。
// 实测内核栈用量 113 KiB（见上），512 KiB 仍有 4.5× 余量；降到 128 帧后
// 单条栈落在最大连续段以内，配合 pmm::kstack_alloc 的退休池复用即可。
pub const KSTACK_FRAMES: usize = 128;

#[derive(Clone, Copy)]
pub struct TlsModule {
    pub init: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub align: u64,
    /// Signed x86_64 Variant II offset from FS/TP to this module's block.
    pub offset: i64,
}

impl TlsModule {
    pub const fn empty() -> Self {
        Self {
            init: 0,
            filesz: 0,
            memsz: 0,
            align: 1,
            offset: 0,
        }
    }
    pub const fn active(&self) -> bool {
        self.memsz != 0
    }
}

// -----------------------------------------------------------------------
// Process / Thread state
// -----------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProcState {
    Free,     // slot unused
    Running,  // currently executing
    Sleeping, // blocked on I/O or event
    Exiting,  // resources are being closed; not reusable/reapable yet
    Zombie,   // exited, waiting for parent wait()
    Stopped,  // stopped by SIGSTOP/SIGTSTP (job control); not scheduled
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ThreadState {
    Free,
    Runnable,
    Running,
    Blocked,
    Exited,
}

/// Execution context owned by a thread. Kernel contexts never carry a user
/// iret frame and must use the dedicated kernel switch path once present.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadKind {
    User,
    Kernel,
}

// -----------------------------------------------------------------------
// Saved CPU context (x86_64 long-mode registers)
// Saved/restored during a context switch.
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
pub struct Context {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub rsp: u64,
    pub rip: u64,
    pub rflags: u64,
}

impl Context {
    pub const fn zero() -> Self {
        Context {
            rax: 0,
            rbx: 0,
            rcx: 0,
            rdx: 0,
            rsi: 0,
            rdi: 0,
            rbp: 0,
            rsp: 0,
            rip: 0,
            rflags: 0x202,
        } // IF=1
    }
}

// -----------------------------------------------------------------------
// XSAVE 保存区(x87+SSE+AVX/AVX-512,按 XCR0 掩码)。必须 64 字节对齐
// (XSAVE 要求;FXSAVE 只要 16)。我们把它直接内嵌进 Thread,无需额外分配。
// CPU 无 XSAVE 时 sched 回退 FXSAVE 路径,仍写这个缓冲区的前 512 字节。
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct FpuState {
    pub bytes: [u8; crate::fpu::FPU_STATE_MAX],
}

impl FpuState {
    pub const fn zero() -> Self {
        FpuState {
            bytes: [0u8; crate::fpu::FPU_STATE_MAX],
        }
    }
}

/// Per-process 褰撳墠宸ヤ綔鐩綍锛圲TF-8 缁濆璺緞锛屼互 "/" 寮€澶达級銆?
pub const PROC_CWD_LEN: usize = 512;

#[derive(Clone, Copy)]
pub struct ProcCwd {
    pub buf: [u8; PROC_CWD_LEN],
    pub len: usize,
    pub inode: u64,
}

impl ProcCwd {
    pub const fn root() -> Self {
        let mut b = [0u8; PROC_CWD_LEN];
        b[0] = b'/';
        ProcCwd {
            buf: b,
            len: 1,
            inode: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("/")
    }

    pub fn set(&mut self, s: &[u8]) {
        let n = s.len().min(PROC_CWD_LEN);
        self.buf[..n].copy_from_slice(&s[..n]);
        self.len = n;
    }

    pub fn set_inode(&mut self, ino: u64) {
        self.inode = ino;
    }
}

// -----------------------------------------------------------------------
// Per-process stdin VT100 escape sequence buffer
// -----------------------------------------------------------------------
const ESC_BUF_LEN: usize = 8;

#[derive(Clone, Copy)]
pub struct EscBuf {
    pub data: [u8; ESC_BUF_LEN],
    pub len: u8,
    pub pos: u8,
}

impl EscBuf {
    pub const fn empty() -> Self {
        EscBuf {
            data: [0u8; ESC_BUF_LEN],
            len: 0,
            pos: 0,
        }
    }
    pub fn pop(&mut self) -> Option<u8> {
        if self.pos < self.len {
            let b = self.data[self.pos as usize];
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }
    pub fn fill(&mut self, seq: &[u8]) {
        let n = seq.len().min(ESC_BUF_LEN);
        self.data[..n].copy_from_slice(&seq[..n]);
        self.len = n as u8;
        self.pos = 0;
    }
}

// -----------------------------------------------------------------------
// Thread control block
// -----------------------------------------------------------------------
#[derive(Clone)]
pub struct Thread {
    pub tid: u32,
    pub kind: ThreadKind,
    pub state: ThreadState,
    pub ctx: Context,
    pub stack_top: u64,         // virtual stack top (user VA)
    pub kernel_stack_top: u64,  // kernel-mode stack top for this thread
    pub kernel_stack_phys: u64, // physical base, retained for PMM release
    pub kstack_rsp: u64,        // saved kernel-stack RSP (points at a trap frame)

    pub user_fs_base: u64,      // IA32_FS_BASE restored before returning to ring 3
    /// Per-thread dynamic TLS vector. Index is the dynlinker module ID;
    /// values are thread-private module block bases, never shared on clone.
    pub tls_dtv: Vec<u64>,
    /// User address currently awaited through FUTEX_WAIT; zero when runnable.
    pub futex_addr: u64,
    /// WAIT_BITSET mask for this futex waiter (MATCH_ANY for FUTEX_WAIT).
    pub futex_bitset: u32,
    /// SEM/MQ 带超时等待的绝对截止（单调纳秒，0 = 无在途超时）。
    /// 与 `futex_deadline_ns` 同构：重放时不能把相对超时重新计时。
    pub ipc_wait_deadline_ns: u64,
    /// `pselect` 跨重放保存的原始信号掩码与"已安装"标记。
    /// pselect 会重放整条 syscall，重放时若再次保存就会把新掩码当成原掩码。
    pub pselect_saved_mask: u64,
    pub pselect_armed: bool,
    /// FUTEX_WAIT/WAIT_BITSET 的绝对截止（单调纳秒，0 = 无在途超时）。
    /// 阻塞经「重放整条 syscall」实现，重放时相对超时不能重新计时，故截止点
    /// 存在线程上、由重放入口统一裁决（与 `poll_deadline_ns` 同构）。
    pub futex_deadline_ns: u64,
    /// 诊断：本线程最近一次定时睡眠的 [注册时刻, 截止, 唤醒时刻]（纳秒）。
    pub diag_arm: u64,
    pub diag_dl: u64,
    pub diag_woke: u64,
    /// Timer tick at which this thread's nanosleep completes.
    pub sleep_until: u64, // 绝对单调纳秒唤醒截止（P6 hrtimer，0 = 未在睡）。
    /// poll(2) 有界超时的绝对截止（单调 ns，0 = 无在途 poll）。阻塞点会重放
    /// 整条 syscall，重放必须沿用同一个截止点，否则超时窗口被无限推后。
    pub poll_deadline_ns: u64,
    /// nanosleep 的相对超时在重放间必须保持不变（0005 §12.81）：sh 的前台
    /// 等待每 5 ms 调一次 nanosleep，若重放重新计时，一次丢唤醒就能把 shell
    /// 永久挂在轮询里。0 = 无在途 nanosleep。
    pub nanosleep_deadline_ns: u64,
    /// V8：clock_nanosleep 的独立完成槽 token（0 = 无）。结果状态在
    /// `core::completion` 的槽池里，线程只持 token。
    pub pending_completion: u64,
    /// Dynamic-loader read-side epoch; zero means quiescent.
    pub rtld_epoch: u64,
    pub exit_code: i32,
    /// Saved FPU/SSE/AVX state (XSAVE format, 64-byte aligned; legacy
    /// FXSAVE path uses the first 512 bytes when XSAVE is unavailable).
    /// Only valid when fpu_valid == true.
    pub fpu_state: FpuState,
    /// Whether fpu_state holds a meaningful saved context.
    /// False for a brand-new thread that has never touched the FPU.
    pub fpu_valid: bool,
    pub ipc_wait_kind: u8,
    pub ipc_wait_id: u32,
    /// 阻塞时的 syscall 号（0 = 未知）。`block_and_restart_syscall` 记录，
    /// 供 stuck dump 指认"是哪个 syscall 把线程挂住的"（0005 §12.74）。
    pub block_nr: u64,
    /// 服务 RPC 等待的起始 tick（0 = 未在等）。**不能**复用 `ipc_block_tick`：
    /// 后者在每次 `wake_one` 里都会被清零（用于优先级提升），记不住起点。
    pub svc_wait_since: u64,
    /// 阻塞时刻（time::ticks()），用于 IPC 唤醒时计算等待时长，
    /// 给短等待线程临时优先级提升（prio_boost）。0 = 未在 IPC 等待。
    pub ipc_block_tick: u64,
    /// Scheduling priority, 0 (lowest) ..= 255 (highest). 128 is the default
    /// interactive band. Band layout documented in docs/CONCURRENCY.md.
    pub priority: u8,
    /// POSIX 调度类：0=SCHED_OTHER（默认，时间片轮转优先级带）。
    /// 1=SCHED_FIFO（同优先级不轮转，跑完阻塞/yield 才让出）。
    /// 2=SCHED_RR（同优先级按 QUANTUM 时间片轮转）。由
    /// sys_sched_setscheduler 设置；tick 抢占逻辑按此区分。
    pub sched_class: u8,
    // ----------------------------------------------------------------
    // SCHED_DEADLINE (class 3) 独有字段。deadline_active=false 时忽略。
    // ----------------------------------------------------------------
    /// 绝对截止时间（纳秒，time::now_ns 基准）。
    pub deadline_ns: u64,
    /// 本周期所需 CPU 时间预算（纳秒，剩余值，消耗递减）。
    pub runtime_budget_ns: u64,
    /// 原始预算值（period 到期重置时用）。
    pub budget_orig_ns: u64,
    /// 周期长度（纳秒）。period 到期时重置 budget + deadline。
    pub period_ns: u64,
    /// 是否激活 DEADLINE 调度（true=参与 band 7 deadline 排序）。
    pub deadline_active: bool,
    /// SCHED_SPORADIC：预算耗尽期的低优先级 + 补充期恢复的高优先级（0=未配置）。
    pub sporadic_low: u8,
    pub sporadic_prio: u8,
    /// Priority-inheritance boost: while this thread holds a Mutex that a
    /// higher-priority thread is waiting on, `prio_boost` raises its
    /// effective scheduling priority (`priority + prio_boost`, saturating)
    /// so the owner is scheduled sooner and releases the lock. Cleared on
    /// unlock. Single-level inheritance for now; chains deferred.
    pub prio_boost: u8,
    /// P2 (chain PI): address of the mutex this thread is currently parked
    /// on (`*const Mutex as u64`), or None.  Lets propagate_boost walk the
    /// owner chain: if the owner is itself waiting on another lock, the
    /// priority demand is forwarded up that chain.
    pub pi_waiting_on: Option<u64>,
    /// P4.5：上次运行核（唤醒亲和 / 负载均衡均依据；首次调度由 pick_next 自愈）。
    pub last_cpu: u8,
    /// 双核共栈防线：当前正在运行该线程的核（`cpu_id()+1`，0 = 不在任何核上）。
    ///
    /// **判定必须同时要求 `state == Running`**：阻塞路径有 20 多处直接
    /// `state = Blocked`，逐一清 owner 是漏一处就误判的来源（旧实现正因为
    /// 漏清而把合法线程拒绝激活，服务线程长时间不被调度）。把 owner 和
    /// state 绑在一起看，陈旧 owner 在非 Running 状态下自然失效。
    pub owner_cpu: u8,
    /// 切换途中（2026-11-10，移植自 0005 §12.36.7）：`pick_next` 把出场线程
    /// 置 Runnable 并入队时，该线程**仍在原核上执行**（还没真正换栈）。若
    /// 另一核此刻把它认领走，两核会共用同一个内核栈，trap 帧互相覆盖 →
    /// `iretq` 到数据/野地址（现场：RIP=0x8001/0x8002、帧里 `rip` 槽等于
    /// 本核内核栈物理基址）。置位期间任何核都不得认领；由原核在**下一次
    /// 进入调度点**（此时已不在它的栈上）清位。
    pub in_transit: bool,
    /// 把 `in_transit` 置起来、并且**还没到达下一个调度点**的那个核
    /// （`cpu_id + 1`；0 = 没有）。由该核在调度点按此字段清理。
    ///
    /// 为什么放在线程上而不是每核一个槽（0005 §12.68）：旧实现的
    /// `SWITCHED_FROM[cpu]` 只有一格，后一次切出会**覆盖**前一条线程的记录，
    /// 被覆盖的那条 `in_transit` 就再也没人清 → 谁都不敢认领它
    /// （现场 `activate_and_restore` 命中原因 4 连续 6 次，pid 1/2/5 都中）。
    pub transit_cpu: u8,
    /// P6：CPU 亲和位码（bit i = 允许核 i），0 = 不限（默认）。
    /// 由 sys_sched_setaffinity 设置；唤醒/选核均按此过滤。
    pub affinity: u64,
    ///    ߳  Ƿ       ??stdin   ȡ ϣ      IRQ ֻ         ̣߳ 
    /// 避免把无关 Blocked 线程假唤醒成"Runnable 但不在队列"。
    pub stdin_waiting: bool,
    /// 上一次 `block_and_restart_syscall` 见过并已 `rip -= 2` 的帧 RIP。
    ///
    /// 同一次 syscall 派发里可能多次走重放（read/poll 的有界等待循环）；
    /// 旧实现每次都减 2，第二次就落到 `syscall` 指令**中间**（现场：login
    /// RIP=syscall-2，执行 `00 00` = `add [rax],al`，CR2=3 → SIGSEGV）。
    /// 判据：`rip == replay_rip - 2` 表示这帧已经减过，不再减。
    pub replay_rip: u64,
    /// CPU runtime in scheduler ticks (100 Hz). Consumed by SSM watchdog.
    pub runtime_ticks: u64,
    /// last time this thread was selected by the scheduler (time::ticks()).
    /// Lightweight services (tty/sysmgr wake every 10ms) run less than one
    /// tick per wake, so runtime_ticks stalls forever; the init watchdog uses
    /// this field instead: any dispatch (even one instruction) advances it,
    /// so only truly starved/stuck threads stop advancing.
    pub last_sched_tick: u64,
    /// CFS         ʱ 䣨SCHED_OTHER   ƽ   ȼ            ж ??tick ??
    ///  ۼƣ FIFO/RR     ڳ ʼֵ       빫ƽ ֻ        ȼ       ??
    pub vruntime: u64,
    /// 上次上下文切换时刻（time::ticks()），用于计算运行段虚拟时间增量。
    pub last_switch_ticks: u64,
}

impl Thread {
    pub const fn empty() -> Self {
        Thread {
            tid: 0,
            kind: ThreadKind::User,
            state: ThreadState::Free,
            ctx: Context::zero(),
            stack_top: 0,
            kernel_stack_top: 0,
            kernel_stack_phys: 0,
            kstack_rsp: 0,
            user_fs_base: 0,
            tls_dtv: Vec::new(),
            futex_addr: 0,
            futex_bitset: u32::MAX,
            futex_deadline_ns: 0,
            diag_arm: 0,
            diag_dl: 0,
            diag_woke: 0,
            ipc_wait_deadline_ns: 0,
            pselect_saved_mask: 0,
            pselect_armed: false,
            sleep_until: 0,
            poll_deadline_ns: 0,
            nanosleep_deadline_ns: 0,
            pending_completion: 0,
            rtld_epoch: 0,
            exit_code: 0,
            fpu_state: FpuState::zero(),
            fpu_valid: false,
            ipc_wait_kind: 0,
            ipc_wait_id: 0,
            block_nr: 0,
            svc_wait_since: 0,
            ipc_block_tick: 0,
            priority: 128,
            sched_class: 0,
            deadline_ns: 0,
            runtime_budget_ns: 0,
            budget_orig_ns: 0,
            period_ns: 0,
            deadline_active: false,
            sporadic_low: 0,
            sporadic_prio: 0,
            prio_boost: 0,
            pi_waiting_on: None,
            last_cpu: 0,
            owner_cpu: 0,
            in_transit: false,
            transit_cpu: 0,
    affinity: 0,
            stdin_waiting: false,
            replay_rip: 0,
            runtime_ticks: 0,
            last_sched_tick: 0,
            vruntime: 0,
            last_switch_ticks: 0,
        }
    }
    pub fn is_alive(&self) -> bool {
        matches!(
            self.state,
            ThreadState::Runnable | ThreadState::Running | ThreadState::Blocked
        )
    }
}

// -----------------------------------------------------------------------
// POSIX resource limits
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
pub struct Rlimit {
    pub cur: u64,
    pub max: u64,
}

impl Rlimit {
    pub const fn infinity() -> Self {
        Self { cur: abi::resource::RLIM_INFINITY, max: abi::resource::RLIM_INFINITY }
    }
}

const fn default_rlimits() -> [Rlimit; abi::resource::RLIMIT_NLIMITS] {
    let mut r = [Rlimit::infinity(); abi::resource::RLIMIT_NLIMITS];
    r[abi::resource::RLIMIT_NPROC as usize] = Rlimit { cur: 256, max: 256 };
    r[abi::resource::RLIMIT_NOFILE as usize] = Rlimit { cur: 4096, max: 4096 };
    r
}

// -----------------------------------------------------------------------
// Process control block
// -----------------------------------------------------------------------
#[derive(Clone)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    /// POSIX 进程组 id（作业控制；0 表示尚未入组，按自身 pid 成组）。
    pub pgid: u32,
    /// POSIX 会话 id（setsid 后= 会话首进程 pid），0 表示无会话。
    pub sid: u32,
    /// 控制终端 id（tty 序号），0 = 无控制终端。FormaOS 当前无独立
    /// tty 驱动，字段供作业控制 syscall 记录与回溯。
    pub tty: u32,
    // -------------------------------------------------------------------
    // ptrace 状态（精简版：TRACEME / syscall-stop / PEEK POKE / GETREGS /
    // SETREGS / CONT / SYSCALL / DETACH锛?
    // -------------------------------------------------------------------
    /// 跟踪者 pid，0 = 未被跟踪。
    pub tracer: u32,
    /// 0 = 关闭，1 = 在下一次 syscall 入口停（PTRACE_SYSCALL 激活），
    /// 2 = 当前停在 syscall 入口（等 tracer 的 CONT/SYSCALL/DETACH）。
    pub trace_mode: u8,
    /// 本次 stop 是否已被 tracer 的 wait 报告（防重复报告）。
    pub trace_reported: bool,
    /// syscall-stop ʱ ļĴ      գ Linux x86_64 `struct user_regs_struct`
    /// 甯冨眬锛?7脳u64锛歳15..r8 / rbp rbx / r11..r8 / rax rcx rdx rsi rdi /
    /// orig_rax / rip cs eflags rsp ss / fs gs ds es fs gs锛夈€侴ETREGS 鐩存帴
    /// 比对，SETREGS 写回。
    pub ptrace_regs: [u64; 27],
    pub state: ProcState,
    pub name: [u8; PROC_NAME_LEN],
    pub name_len: u8,
    /// Absolute path of the executable the process was started from; backs
    /// the POSIX `/proc/self/exe` and `/proc/<pid>/exe` readlink targets.
    pub exe: alloc::string::String,
    pub exit_code: i32,
    /// Process credentials used by VFS discretionary-access checks.
    pub creds: crate::security::Credentials,
    /// POSIX resource limits; inherited across fork and preserved across exec.
    pub rlimits: [Rlimit; abi::resource::RLIMIT_NLIMITS],
    /// mlockall(MCL_FUTURE): new VMAs start pinned.
    pub mlock_future: bool,
    /// Once set, credential-raising operations and setuid-on-exec are denied.
    pub privilege_locked: bool,
    /// Monotonic sandbox policy (inherited across fork/exec).
    pub sandbox: crate::security::sandbox::SandboxPolicy,
    /// Absolute audit cursor for audit_read (0 = not opened).
    pub audit_cursor: u64,
    pub threads: Vec<Thread>,
    pub page_dir: UserPageDir, // user page directory (CR3); invalid for kernel
    /// Environment block: packed nul-terminated `KEY=VALUE` entries.
    pub env: Vec<u8>,
    pub env_len: u32,
    // -------------------------------------------------------------------
    // POSIX signal state
    // -------------------------------------------------------------------
    /// Bitmask of signals delivered but not yet handled (bit N = signal N).
    pub sig_pending: u64,
    /// Bitmask of signals currently blocked (masked) by the process.
    pub sig_blocked: u64,
    /// Per-signal disposition: user-space handler VA, or SIG_DFL(0)/SIG_IGN(1).
    pub sig_handlers: [u64; NSIG],
    /// User-space sigreturn trampoline VA (set by first sigaction; the kernel
    /// pushes it as the handler's return address so the handler `ret`s into it,
    /// which then invokes sys_sigreturn to restore the interrupted context).
    pub sig_restorer: u64,
    /// 自上次 `sigsuspend_hit()` 查询以来是否有真实 handler 被投递。
    /// 用户态 `sigsuspend` 靠它判断“handler 已运行、应返回 EINTR”。
    pub sigsuspend_hit: bool,
    /// 每个信号待投递的 `siginfo` 元数据（见 `SigInfo`）。标准信号不排队，
    /// 同号只保留最近一次；`sigqueue` 的值从这里进入 `siginfo_t.si_value`。
    pub sig_info: [SigInfo; NSIG],
    /// 实时信号队列（标准信号不入队）。上限在内核投递点统一约束。
    pub rt_queue: Vec<QueuedSignal>,
    /// POSIX mlock 的页粒度锁定区间（用户 VA，页对齐）。`mlockall` 仍用
    /// VMA_PINNED 整段标记；两者在 swap 路径上叠加生效。
    pub locked: Vec<(u64, u64)>,
    /// 每个信号的 `sa_flags`（目前只关心 SA_ONSTACK）。
    pub sig_flags: [u32; NSIG],
    /// 备用信号栈（sigaltstack）：sp / size / flags（SS_DISABLE）。
    pub sig_altstack_sp: u64,
    pub sig_altstack_size: u64,
    pub sig_altstack_flags: u32,
    /// 当前是否正在备用栈上执行 handler（sigreturn 清除）。
    pub on_altstack: bool,
    /// `mmap(MAP_SHARED)` 得到的 shm 映射：(用户 VA, ShmRegion id)。
    /// `munmap` 靠它找到对应区域并释放映射引用（否则映射计数泄漏，
    /// 区域永远等不到释放）。
    pub shm_maps: Vec<(u64, u32)>,
    // -------------------------------------------------------------------
    // Resource table锛圥rocess Resource 鈥?Phase 3.1锛?
    // -------------------------------------------------------------------
    /// Per-process 褰撳墠宸ヤ綔鐩綍
    pub cwd: ProcCwd,
    /// stdin VT100 escape sequence buffer
    pub esc: EscBuf,
    /// Placement hint for anonymous mappings. The VMM verifies every range
    /// against the active page table, so this is not part of the user ABI.
    pub mmap_brk: u64,
    /// VMA 区间记录（demand paging）：匿名 mmap 与 exec 初始栈的虚拟
    ///      + Ȩ ޡ ȱҳ   Է  䡢mmap   ͻ  ⡢  ??copy    ׹   ??
    pub vmas: Vec<Vma>,
    /// Guard page and mapped bounds of the initial user stack. These are
    /// kernel metadata, not fixed user ABI addresses.
    pub user_stack_guard: u64,
    pub user_stack_base: u64,
    pub user_stack_top: u64,
    /// Timer tick at which a nanosleeping process becomes runnable; zero when
    /// the process is not in a timed sleep.
    pub sleep_until: u64, // 绝对单调纳秒唤醒截止（P6 hrtimer，0 = 未在睡）。
    /// Process-wide TLS module templates registered by dynlinker.
    pub tls_modules: Vec<TlsModule>,
    /// Dynamic-loader finalizer entry armed for the next process exit.
    pub rtld_fini: u64,
    /// Monotonic epoch used by dynlinker deferred reclamation.
    pub rtld_epoch: u64,
    /// 进程出生序号（PID 复用防护；系统升级租约绑定 (pid, spawn_serial)）。
    pub spawn_serial: u64,
    pub caps: Vec<CapEntry>,
    // -------------------------------------------------------------------
    // FPM bundle identity（K3）：exec 时从注册表解析注入；空 = 传统程序。
    // -------------------------------------------------------------------
    /// 所属 bundle 的反向域名 id（空字符串表示非 bundle 进程）。
    pub bundle_id: alloc::string::String,
    /// 所属 bundle 实例 id（0 = 无；fpm 注册表权威）。
    pub bundle_instance: u32,
    /// exec 时整体注入的不可变权限策略；传统程序为基线策略。
    pub bundle_policy: alloc::sync::Arc<crate::bundle::entry::PermissionPolicy>,
}

impl Process {
    pub fn empty() -> Self {
        Process {
            pid: 0,
            ppid: 0,
            pgid: 0,
            sid: 0,
            tty: 0,
            tracer: 0,
            trace_mode: 0,
            trace_reported: false,
            ptrace_regs: [0u64; 27],
            state: ProcState::Free,
            name: [0u8; PROC_NAME_LEN],
            name_len: 0,
            exe: alloc::string::String::new(),
            exit_code: 0,
            creds: crate::security::Credentials::root(),
            rlimits: default_rlimits(),
            mlock_future: false,
            privilege_locked: false,
            sandbox: crate::security::sandbox::SandboxPolicy::none(),
            audit_cursor: 0,
            threads: Vec::new(),
            page_dir: UserPageDir::invalid(),
            env: Vec::new(),
            env_len: 0,
            sig_pending: 0,
            sig_blocked: 0,
            sig_handlers: [SIG_DFL; NSIG],
            sig_restorer: 0,
            sigsuspend_hit: false,
        sig_info: [SigInfo::user(); NSIG],
        rt_queue: Vec::new(),
        locked: Vec::new(),
        sig_flags: [0; NSIG],
        sig_altstack_sp: 0,
        sig_altstack_size: 0,
        sig_altstack_flags: 2,
        on_altstack: false,
        shm_maps: Vec::new(),
            cwd: ProcCwd::root(),
            esc: EscBuf::empty(),
            mmap_brk: 0,
            vmas: Vec::new(),
            user_stack_guard: 0,
            user_stack_base: 0,
            user_stack_top: 0,
            sleep_until: 0,
            tls_modules: Vec::new(),
            rtld_fini: 0,
            rtld_epoch: 1,
            spawn_serial: 0,
            caps: Vec::new(),
            bundle_id: alloc::string::String::new(),
            bundle_instance: 0,
            bundle_policy: alloc::sync::Arc::new(crate::bundle::entry::PermissionPolicy {
                capabilities: 0,
                raw_rules: alloc::vec::Vec::new(),
                default_deny: false,
            }),
        }
    }
    pub fn is_alive(&self) -> bool {
        // Stopped Ҳ Ǵ  ̬    ҵ   ƣ   ??SIGCONT/ źż   /ɱ    ??
        // 调度由线程状态（Blocked）保证 stopped 进程不被调度。
        matches!(self.state, ProcState::Running | ProcState::Sleeping | ProcState::Stopped)
    }

    pub fn overlaps_initial_stack(&self, start: u64, end: u64) -> bool {
        self.user_stack_guard != 0 && start < self.user_stack_top && end > self.user_stack_guard
    }
    /// Number of live threads.
    pub fn thread_count(&self) -> usize {
        self.threads.iter().filter(|t| t.is_alive()).count()
    }
    pub fn state_str(&self) -> &'static str {
        match self.state {
            ProcState::Free => "free",
            ProcState::Running => "R",
            ProcState::Sleeping => "S",
            ProcState::Exiting => "E",
            ProcState::Zombie => "Z",
            ProcState::Stopped => "T",
        }
    }

    /// Look up `key` in the environment block; returns the VALUE slice
    /// (bytes after `=`) of the first matching `KEY=VALUE` entry.
    pub fn env_get(&self, key: &[u8]) -> Option<&[u8]> {
        let mut i = 0usize;
        let len = (self.env_len as usize).min(self.env.len());
        while i < len {
            // find end of this entry (nul)
            let start = i;
            while i < len && self.env[i] != 0 {
                i += 1;
            }
            let entry = &self.env[start..i];
            i += 1; // skip nul
                    // split at '='
            if let Some(eq) = entry.iter().position(|&b| b == b'=') {
                if &entry[..eq] == key {
                    return Some(&entry[eq + 1..]);
                }
            }
        }
        None
    }

    /// Set `key=val` in the environment block, replacing any existing entry
    /// for `key`.  Returns false if the block would overflow.
    pub fn env_set(&mut self, key: &[u8], val: &[u8]) -> bool {
        // Remove any existing entry for this key first.
        self.env_remove(key);
        let need = key.len() + 1 + val.len() + 1; // KEY=VAL\0
        let len = self.env_len as usize;
        if len + need > ENV_BYTES {
            return false;
        }
        let target = len + need;
        // env_remove 只缩小 env_len，不缩小 Vec；这里必须用 saturating_sub，
        // 否则 "先 remove 再 set" 会 usize 下溢，try_reserve(巨大) 失败，
        // 后续所有 setenv 都静默失败（服务身份 FORMA_SERVICE 丢失）。
        let extra = target.saturating_sub(self.env.len());
        if extra != 0 && self.env.try_reserve(extra).is_err() {
            return false;
        }
        self.env.resize(target, 0);
        let mut p = len;
        self.env[p..p + key.len()].copy_from_slice(key);
        p += key.len();
        self.env[p] = b'=';
        p += 1;
        self.env[p..p + val.len()].copy_from_slice(val);
        p += val.len();
        self.env[p] = 0;
        p += 1;
        self.env_len = p as u32;
        true
    }

    /// Remove `key` from the environment (unsetenv).
    pub fn env_unset(&mut self, key: &[u8]) {
        self.env_remove(key);
    }

    /// Remove the entry (if any) matching `key`, compacting the block.
    fn env_remove(&mut self, key: &[u8]) {
        let mut i = 0usize;
        let len = self.env_len as usize;        while i < len {
            let start = i;
            while i < len && self.env[i] != 0 {
                i += 1;
            }
            let end = i; // points at nul
            let entry = &self.env[start..end];
            let matched = entry
                .iter()
                .position(|&b| b == b'=')
                .map(|eq| &entry[..eq] == key)
                .unwrap_or(false);
            let next = end + 1; // start of following entry
            if matched {
                // shift the tail [next..len) down over [start..)
                let tail = len - next;
                for k in 0..tail {
                    self.env[start + k] = self.env[next + k];
                }
                self.env_len = (start + tail) as u32;
                return;
            }
            i = next;
        }
    }

    /// Start with an empty environment. PID 1 loads `/Config/system/
    /// environment.conf`; children inherit the configured values.
    pub fn env_seed_defaults(&mut self) {
        self.env_len = 0;
        if !DEFAULT_PATH.is_empty() {
            self.env_set(b"PATH", DEFAULT_PATH);
        }
    }
}

// IPC Capability table
pub const CAP_READ: u32 = 1 << 0;
pub const CAP_WRITE: u32 = 1 << 1;
pub const CAP_MAP: u32 = 1 << 2;
pub const CAP_TRANSFER: u32 = 1 << 3;
pub const CAP_DUP: u32 = 1 << 4;
/// fd 级非阻塞标志（POSIX O_NONBLOCK）。管道/pty/socket 这类 cap 没有
/// vfs Fd 条目，`fcntl(F_SETFL)` 无处存放该位；std 的 `Command::output()`
/// 正是先对管道 `set_nonblocking(true)` 再 poll，此前 F_SETFL 走
/// `resolve_vfd`（只认 File）直接返回 EBADF，导致 `output()` 必然 panic。
pub const CAP_NONBLOCK: u32 = 1 << 5;
/// fd 级 exec-关闭标志（POSIX FD_CLOEXEC）。存于 CapEntry.rights 高位，
/// 对任意 cap 类型（File/Port/pty…）统一生效——管道/端口 fd 没有
/// vfs Fd 条目，此前无处存放该位，导致 std spawn 握手 socketpair 与
/// sudo-rs errpipe 在 exec 后泄漏、父进程读 EOF 永久阻塞。
pub const CAP_CLOEXEC: u32 = 1 << 31;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CapObject {
    None,
    File(i32),        // vfs fd index
    PtyMaster(usize), // PTYS table index（master 端：读 master_rx / 写 slave_rx）。
    PtySlave(usize),  // PTYS table index（slave 端：读 slave_rx / 写 master_rx）。
    TimerFd(usize),   // TIMERFDS table index（timerfd：read 到期计数 / poll 可读）。
    PortSend(u32),
    PortRecv(u32),
    Socket(u32), // socket 子系统槽位(subsystem/socket)
    Signal(u32),
    ShmRegion(u32),
    /// POSIX 消息队列对象（mq_open 返回的句柄）。
    Mq(u32),
    Namespace(u32),
    /// Sandbox policy token (index into security::sandbox::TOKENS).
    Sandbox(u32),
    Stdin,
    Stdout,
    Stderr,
}

#[derive(Clone)]
pub struct CapEntry {
    pub object: CapObject,
    pub rights: u32,
}

impl CapEntry {
    /// True when every bit in `need` is present on this capability.
    pub fn has(&self, need: u32) -> bool {
        need == 0 || self.rights & need == need
    }

    /// exec-关闭位查询（CAP_CLOEXEC，见常量注释）。
    pub fn cloexec(&self) -> bool {
        self.rights & CAP_CLOEXEC != 0 && self.object != CapObject::None
    }

    pub fn set_cloexec(&mut self, on: bool) {
        if on {
            self.rights |= CAP_CLOEXEC;
        } else {
            self.rights &= !CAP_CLOEXEC;
        }
    }
}

impl CapEntry {
    pub const fn free() -> Self {
        CapEntry {
            object: CapObject::None,
            rights: 0,
        }
    }
    pub fn is_free(&self) -> bool {
        self.object == CapObject::None && self.rights == 0
    }
}
