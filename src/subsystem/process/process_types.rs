// src/process.rs 鈥?Process and thread table (RAM only, never persisted)

use crate::println;
use crate::vmm::UserPageDir;
use crate::vmm::{Vma, VmaKind};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

// DEFAULT_PATH 鍘熺敱 build.rs 浠?boot/image_config.json 鐨?variables.PATH 鐢熸垚
// 骞跺啓鍏?OUT_DIR/image_defaults.rs銆俠uild-script 鍦ㄦ湰娌欑鏃犳硶浠ュ涓昏韩浠芥墽琛?
// 涓?OUT_DIR hash 涓嶇ǔ瀹氾紝鏀逛负鐩存帴甯搁噺锛屽彇鍊间笌 image_config.json 淇濇寔涓€鑷淬€?
pub const DEFAULT_PATH: &[u8] = b"/Apps/system/coreutils:/System/bin";

// -----------------------------------------------------------------------
// Limits
// -----------------------------------------------------------------------
pub const PROC_NAME_LEN: usize = 16;
/// Number of signals (1..=NSIG-1 valid; index 0 unused, POSIX-style).
pub const NSIG: usize = 32;

// -----------------------------------------------------------------------
// POSIX signal numbers (subset; Linux i386 values)
// -----------------------------------------------------------------------
pub const SIGHUP: u32 = 1;
pub const SIGINT: u32 = 2;
pub const SIGKILL: u32 = 9; // cannot be caught or blocked
pub const SIGSEGV: u32 = 11;
pub const SIGTERM: u32 = 15;
pub const SIGCHLD: u32 = 17;
pub const SIGCONT: u32 = 18;
pub const SIGSTOP: u32 = 19;
pub const SIGTSTP: u32 = 20;

/// Handler value meaning "default action" (SIG_DFL).
pub const SIG_DFL: u64 = 0;
/// Handler value meaning "ignore" (SIG_IGN).
pub const SIG_IGN: u64 = 1;
/// Per-process environment block size (bytes).  Holds nul-terminated
/// `KEY=VALUE` entries packed back-to-back (envp style).  Inherited on
/// fork and preserved across exec (Unix semantics).
pub const ENV_BYTES: usize = 256;
/// Per-process kernel-stack size in 4-KiB frames.
/// Must comfortably hold a trap frame and nested filesystem transaction
/// buffers used while servicing syscalls.
// RedoxFS metadata, directory, and mutation transactions have a deep call
// chain with several on-stack block buffers. The bootstrap path already needs
// 512 KiB for the same filesystem code; syscall stacks must provide the same
// headroom or ls/touch can corrupt the trap frame and triple-fault the VM.
pub const KSTACK_FRAMES: usize = 32;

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
// 512-byte FXSAVE region (SSE/x87 state).  Must be 16-byte aligned.
// We embed it directly in Thread so no extra allocation is needed.
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub struct FpuState {
    pub bytes: [u8; 512],
}

impl FpuState {
    pub const fn zero() -> Self {
        FpuState { bytes: [0u8; 512] }
    }
}

/// Per-process 褰撳墠宸ヤ綔鐩綍锛圲TF-8 缁濆璺緞锛屼互 "/" 寮€澶达級銆?
pub const PROC_CWD_LEN: usize = 128;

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
    pub fn is_empty(&self) -> bool {
        self.pos >= self.len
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
    /// Timer tick at which this thread's nanosleep completes.
    pub sleep_until: u64, // 缁濆鍗曡皟绾崇鍞ら啋鎴锛圥6 hrtimer锛? = 鏈湪鐫★級
    /// Dynamic-loader read-side epoch; zero means quiescent.
    pub rtld_epoch: u64,
    pub exit_code: i32,
    /// Saved FPU/SSE state (FXSAVE format, 512 bytes, 16-byte aligned).
    /// Only valid when fpu_valid == true.
    pub fpu_state: FpuState,
    /// Whether fpu_state holds a meaningful saved context.
    /// False for a brand-new thread that has never touched the FPU.
    pub fpu_valid: bool,
    pub ipc_wait_kind: u8,
    pub ipc_wait_id: u32,
    /// Scheduling priority, 0 (lowest) ..= 255 (highest). 128 is the default
    /// interactive band. Band layout documented in docs/CONCURRENCY.md.
    pub priority: u8,
    /// POSIX 璋冨害绫伙細0=SCHED_OTHER锛堥粯璁わ紝鏃堕棿鐗囪疆杞?浼樺厛绾у甫锛夈€?
    /// 1=SCHED_FIFO锛堝悓浼樺厛绾т笉杞浆锛岃窇瀹?闃诲/yield 鎵嶈鍑猴級銆?
    /// 2=SCHED_RR锛堝悓浼樺厛绾ф寜 QUANTUM 鏃堕棿鐗囪疆杞級銆傜敱
    /// sys_sched_setscheduler 璁剧疆锛泃ick 鎶㈠崰閫昏緫鎹鍖哄垎璁╀綅璇箟銆?
    pub sched_class: u8,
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
    /// P4.5: 涓婃杩愯鏍革紙鍞ら啋浜插拰 / 璐熻浇鍧囪　渚濇嵁锛涢娆¤皟搴︾敱 pick_next 鑷剤锛夈€?
    pub last_cpu: u8,
    /// P6: CPU 浜插拰浣嶆帺鐮侊紙bit i = 鍏佽鏍?i锛夈€? = 涓嶉檺锛堥粯璁わ級銆?
    /// 鐢?sys_sched_setaffinity 璁剧疆锛涘敜閱?鍧囪　/閫夋牳鍧囨寜姝よ繃婊ゃ€?
    pub affinity: u64,
    /// 璇ョ嚎绋嬫槸鍚︽闃诲鍦?stdin 璇诲彇涓婏紙閿洏 IRQ 鍙敜閱掕繖绫荤嚎绋嬶紝
    /// 閬垮厤鎶婃棤鍏?Blocked 绾跨▼鍋囧敜閱掓垚"Runnable 涓斾笉鍦ㄩ槦鍒?锛夈€?
    pub stdin_waiting: bool,
    /// CPU runtime in scheduler ticks (100 Hz). Consumed by SSM watchdog.
    pub runtime_ticks: u64,
    /// last time this thread was selected by the scheduler (time::ticks()).
    /// Lightweight services (tty/sysmgr wake every 10ms) run less than one
    /// tick per wake, so runtime_ticks stalls forever; the init watchdog uses
    /// this field instead: any dispatch (even one instruction) advances it,
    /// so only truly starved/stuck threads stop advancing.
    pub last_sched_tick: u64,
    /// CFS 铏氭嫙杩愯鏃堕棿锛圫CHED_OTHER 鍏钩璋冨害閿級銆備粎鍦ㄨ繍琛屾鎸?tick 宸?
    /// 绱锛汧IFO/RR 鎭掔瓑浜庡垵濮嬪€硷紙涓嶅弬涓庡叕骞宠疆鎹紝鎸変紭鍏堢骇甯︽搴忥級銆?
    pub vruntime: u64,
    /// 涓婃涓婁笅鏂囧垏鎹㈡椂鍒伙紙time::ticks()锛夛紝鐢ㄤ簬璁＄畻杩愯娈佃櫄鎷熸椂闂村閲忋€?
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
            sleep_until: 0,
            rtld_epoch: 0,
            exit_code: 0,
            fpu_state: FpuState::zero(),
            fpu_valid: false,
            ipc_wait_kind: 0,
            ipc_wait_id: 0,
            priority: 128,
            sched_class: 0,
            prio_boost: 0,
            pi_waiting_on: None,
            last_cpu: 0,
    affinity: 0,
            stdin_waiting: false,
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
// Process control block
// -----------------------------------------------------------------------
#[derive(Clone)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    /// POSIX 杩涚▼缁?id锛堜綔涓氭帶鍒讹紱0 琛ㄧず灏氭湭鍏ョ粍锛屾寜鑷韩 pid 鎴愮粍锛夈€?
    pub pgid: u32,
    /// POSIX 浼氳瘽 id锛坰etsid 鍚?= 浼氳瘽棣栬繘绋?pid锛? 琛ㄧず鏃犱細璇濓級銆?
    pub sid: u32,
    /// 鎺у埗缁堢 id锛坱ty 搴忓彿锛? = 鏃犳帶鍒剁粓绔級銆侳ormaOS 褰撳墠鏃犵嫭绔?
    /// tty 椹卞姩锛屽瓧娈典緵浣滀笟鎺у埗 syscall 璁板綍涓庣户鎵裤€?
    pub tty: u32,
    // -------------------------------------------------------------------
    // ptrace 鐘舵€侊紙绮剧畝鐗堬細TRACEME / syscall-stop / PEEK POKE / GETREGS /
    // SETREGS / CONT / SYSCALL / DETACH锛?
    // -------------------------------------------------------------------
    /// 璺熻釜鑰?pid锛? = 鏈璺熻釜锛夈€?
    pub tracer: u32,
    /// 0 = 鍏抽棴锛? = 鍦ㄤ笅涓€娆?syscall 鍏ュ彛鍋滐紙PTRACE_SYSCALL 婵€娲伙級锛?
    /// 2 = 褰撳墠鍋滃湪 syscall 鍏ュ彛锛堢瓑寰?tracer 鐨?CONT/SYSCALL/DETACH锛夈€?
    pub trace_mode: u8,
    /// 鏈 stop 鏄惁宸茶 tracer 鐨?wait 鎶ュ憡锛堥槻閲嶅鎶ュ憡锛夈€?
    pub trace_reported: bool,
    /// syscall-stop 鏃剁殑瀵勫瓨鍣ㄥ揩鐓э紝Linux x86_64 `struct user_regs_struct`
    /// 甯冨眬锛?7脳u64锛歳15..r8 / rbp rbx / r11..r8 / rax rcx rdx rsi rdi /
    /// orig_rax / rip cs eflags rsp ss / fs gs ds es fs gs锛夈€侴ETREGS 鐩存帴
    /// 鎷疯礉锛孲ETREGS 鍐欏洖銆?
    pub ptrace_regs: [u64; 27],
    pub state: ProcState,
    pub name: [u8; PROC_NAME_LEN],
    pub name_len: u8,
    pub exit_code: i32,
    /// Process credentials used by VFS discretionary-access checks.
    pub creds: crate::security::Credentials,
    pub threads: Vec<Thread>,
    pub page_dir: UserPageDir, // user page directory (CR3); invalid for kernel
    /// Environment block: packed nul-terminated `KEY=VALUE` entries.
    pub env: [u8; ENV_BYTES],
    pub env_len: u16,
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
    /// VMA 鍖洪棿璁板綍锛坉emand paging锛夛細鍖垮悕 mmap 涓?exec 鍒濆鏍堢殑铏氭嫙
    /// 鍖洪棿 + 鏉冮檺銆傜己椤垫儼鎬у垎閰嶃€乵map 鍐茬獊妫€娴嬨€佸唴鏍?copy 鍏滃簳鍏辩敤銆?
    pub vmas: Vec<Vma>,
    /// Guard page and mapped bounds of the initial user stack. These are
    /// kernel metadata, not fixed user ABI addresses.
    pub user_stack_guard: u64,
    pub user_stack_base: u64,
    pub user_stack_top: u64,
    /// Timer tick at which a nanosleeping process becomes runnable; zero when
    /// the process is not in a timed sleep.
    pub sleep_until: u64, // 缁濆鍗曡皟绾崇鍞ら啋鎴锛圥6 hrtimer锛? = 鏈湪鐫★級
    /// Process-wide TLS module templates registered by dynlinker.
    pub tls_modules: Vec<TlsModule>,
    /// Dynamic-loader finalizer entry armed for the next process exit.
    pub rtld_fini: u64,
    /// Monotonic epoch used by dynlinker deferred reclamation.
    pub rtld_epoch: u64,
    pub caps: Vec<CapEntry>,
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
            exit_code: 0,
            creds: crate::security::Credentials::root(),
            threads: Vec::new(),
            page_dir: UserPageDir::invalid(),
            env: [0u8; ENV_BYTES],
            env_len: 0,
            sig_pending: 0,
            sig_blocked: 0,
            sig_handlers: [SIG_DFL; NSIG],
            sig_restorer: 0,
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
            caps: Vec::new(),
        }
    }
    pub fn name_str(&self) -> &str {
        let len = self.name_len as usize;
        core::str::from_utf8(&self.name[..len]).unwrap_or("?")
    }
    pub fn is_alive(&self) -> bool {
        // Stopped 涔熸槸瀛樻椿鎬侊紙浣滀笟鎺у埗锛氬彲琚?SIGCONT/淇″彿缁х画/鏉€姝伙級锛?
        // 璋冨害鐢辩嚎绋嬬姸鎬侊紙Blocked锛変繚璇?stopped 杩涚▼涓嶈璋冨害銆?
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
        let len = self.env_len as usize;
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
        let mut p = len;
        self.env[p..p + key.len()].copy_from_slice(key);
        p += key.len();
        self.env[p] = b'=';
        p += 1;
        self.env[p..p + val.len()].copy_from_slice(val);
        p += val.len();
        self.env[p] = 0;
        p += 1;
        self.env_len = p as u16;
        true
    }

    /// Remove `key` from the environment (unsetenv).
    pub fn env_unset(&mut self, key: &[u8]) {
        self.env_remove(key);
    }

    /// Remove the entry (if any) matching `key`, compacting the block.
    fn env_remove(&mut self, key: &[u8]) {
        let mut i = 0usize;
        let len = self.env_len as usize;
        while i < len {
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
                self.env_len = (start + tail) as u16;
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
pub const CAP_CLOEXEC: u32 = 1 << 5;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CapObject {
    None,
    File(i32),        // vfs fd index
    PipeRead(usize),  // PIPES table index
    PipeWrite(usize), // PIPES table index
    PtyMaster(usize), // PTYS table index锛坢aster 绔細璇?master_rx / 鍐?slave_rx锛?
    PtySlave(usize),  // PTYS table index锛坰lave 绔細璇?slave_rx / 鍐?master_rx锛?
    TimerFd(usize),   // TIMERFDS table index锛坱imerfd锛歳ead 鍒版湡璁℃暟 / poll 鍙锛?
    PortSend(u32),
    PortRecv(u32),
    Signal(u32),
    ShmRegion(u32),
    Namespace(u32),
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
    pub const fn free() -> Self {
        CapEntry {
            object: CapObject::None,
            rights: 0,
        }
    }
    pub fn is_free(&self) -> bool {
        self.object == CapObject::None
    }
}
