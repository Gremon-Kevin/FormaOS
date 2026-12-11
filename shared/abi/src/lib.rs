// FormaOS ABI crate（forma-abi）— syscall 编号唯一来源
#![no_std]

pub mod ipc;
pub mod resource;
pub mod security;
// kmod 模块大量使用 prelude 的 Option/None（FFI niche 指针契约），而
// libc fork 经 #[path] 文件包含本 crate 时处于 rustc-dep-of-std 的
// no_core 上下文（无 prelude，54 处 E0425）。libc 只消费上方 SYS_* 常
// 量、从不引用 kmod——在 dep-of-std 编译里整体剔除；内核/kmods/
// libsystem 走普通 crate 依赖，不受影响。
#[cfg(not(feature = "rustc-dep-of-std"))]
pub mod kmod;
//
// no_std；内核与用户态（libsystem/dynlib）经 Cargo path 依赖引用本 crate。
// 历史路径：abi/syscall_numbers.rs（已 crate 化，禁止再用 #[path] 包含）。
//
// 编号分区原则：
//   1. 编号表按 Forma 自身子系统分块排布，不沿用外部内核的编号表；
//   2. 原生族从 640 起按子系统分块，每块 16 宽；606-639 留作经典 Unix 族增长；
//   3. 预留区：883-899 扩展、900-907 媒体、908-915 IOQ、916-923 AI 加速；
//   4. errno 数值保持 POSIX 标准（ENOENT=2 等，POSIX.1-2017 定义，四十余
//      年未变，无漂移风险；内核取负值、用户态取正值，与所有 Unix 一致）。
//
// 本文件是 syscall 编号的唯一来源：任何其他位置的编号定义都是错误。
// 修改编号 = 内核 + libsystem 同步重编译（两者均经 abi:: 命名常量引用）。

// ---- 系统控制 ----
pub const SYS_REBOOT: u32 = 55;
pub const SYS_GETRANDOM: u32 = 563;
pub const SYS_SYSLOG: u32 = 659;
pub const SYS_BOOT_LOG_DUMP: u32 = 660;
pub const SYS_RTC_READ: u32 = 661;
pub const SYS_ARCH_PRCTL: u32 = 662;
/// 内核全局统计快照（Phase P：proc 数据面迁 sysmgr 的结构化出口）：
/// [0..8) mem_total_kb [8..16) mem_free_kb [16..24) idle_ticks
/// [24..32) ctx_switches [32..40) uptime_secs。
pub const SYS_KSTAT: u32 = 669;
pub const SYS_REBOOT_HARD: u32 = 671;

// ---- 进程与线程 ----
pub const SYS_EXIT: u32 = 1;
pub const SYS_FORK: u32 = 2;
pub const SYS_WAIT4: u32 = 7;
pub const SYS_BRK: u32 = 17;
pub const SYS_GETPID: u32 = 20;
pub const SYS_SETUID: u32 = 23;
pub const SYS_GETUID: u32 = 24;
pub const SYS_PTRACE: u32 = 26;
pub const SYS_GETPPID: u32 = 39;
pub const SYS_GETGID: u32 = 47;
pub const SYS_EXECVE: u32 = 59;
pub const SYS_GETRLIMIT: u32 = 144;
pub const SYS_SETGID: u32 = 181;
pub const SYS_GETPROCS: u32 = 658;
pub const SYS_GETENV: u32 = 663;
pub const SYS_SETENV: u32 = 664;
pub const SYS_UNSETENV: u32 = 665;
pub const SYS_PRLIMIT64: u32 = 668;
pub const SYS_SYSCONF: u32 = 670;
pub const SYS_CLONE: u32 = 672;
pub const SYS_THREAD_EXIT: u32 = 673;
pub const SYS_GETTID: u32 = 674;
pub const SYS_SET_TID_ADDRESS: u32 = 675;
pub const SYS_FUTEX: u32 = 676;
pub const SYS_WAIT: u32 = 677;
pub const SYS_EXIT_GROUP: u32 = 678;

// ---- 内存与共享内存 ----
pub const SYS_MSYNC: u32 = 65;
pub const SYS_MUNMAP: u32 = 73;
pub const SYS_MPROTECT: u32 = 74;
pub const SYS_MMAP: u32 = 477;
pub const SYS_SWAPOUT: u32 = 640;
pub const SYS_SHM_CREATE: u32 = 641;
pub const SYS_SHM_CREATE_EX: u32 = 642;
pub const SYS_SHM_GET_ATTRS: u32 = 643;
pub const SYS_SHM_GET_ATTRS_EX: u32 = 644;
pub const SYS_SHM_MAP: u32 = 645;
pub const SYS_SHM_RESIZE: u32 = 646;
pub const SYS_SHM_UNMAP: u32 = 647;
/// shm_open(name, flags, mode) → cap fd：POSIX 命名内存对象（名字在核内小表）。
pub const SYS_SHM_OPEN: u32 = 648;
/// shm_unlink(name)：只删名字，fd 与映射继续有效（正确 unlink-open 语义）。
pub const SYS_SHM_UNLINK: u32 = 649;
/// POSIX 驻留保证（VMA_PINNED + RLIMIT_MEMLOCK）。
pub const SYS_MLOCK: u32 = 650;
pub const SYS_MUNLOCK: u32 = 651;
pub const SYS_MLOCKALL: u32 = 652;
pub const SYS_MUNLOCKALL: u32 = 653;
/// 带截止的信号量等待（`sem_timedwait` 内核侧）。
pub const SYS_SIGNAL_WAIT_TO: u32 = 654;
/// 信号量当前计数（`sem_getvalue`）。
pub const SYS_SIGNAL_VALUE: u32 = 655;
/// POSIX 命名信号量。
pub const SYS_SEM_OPEN: u32 = 695;
pub const SYS_SEM_UNLINK: u32 = 696;
/// `pselect`：原子信号掩码 + 就绪等待。
pub const SYS_PSELECT: u32 = 697;
/// POSIX 消息队列（mq_open/send/recv/notify/unlink/getattr）。
pub const SYS_MQ_OPEN: u32 = 679;
pub const SYS_MQ_SEND: u32 = 680;
pub const SYS_MQ_RECV: u32 = 681;
pub const SYS_MQ_NOTIFY: u32 = 682;
pub const SYS_MQ_UNLINK: u32 = 683;
pub const SYS_MQ_GETATTR: u32 = 684;
/// 带 flags 的 sigaction（SA_ONSTACK 等）与备用信号栈。
pub const SYS_SIGACTION_EX: u32 = 685;
pub const SYS_SIGALTSTACK: u32 = 686;
/// mq_timedsend：满队列时按截止阻塞的发送。
pub const SYS_MQ_TIMEDSEND: u32 = 687;
/// 诊断：读回最近一次定时器唤醒时刻（[armed_at, deadline, woke_at]）。
pub const SYS_TIME_DIAG: u32 = 698;
pub const SYS_RESIZE: u32 = 699;
/// slab 尺寸类统计：`slabstat(out)` 写 `SLAB_CLASSES × 24` 字节
/// （每类 size/hits/misses 各一个 u64）。用于评估 per-CPU 杂志命中率
/// （0005 §11.3.2）。新号段，不动既有编号。
pub const SYS_SLABSTAT: u32 = 700;
/// `sigsuspend_hit()`：查询并清除“自上次查询以来是否有真实 handler 被投递”。
/// 用户态 `sigsuspend` 用它配合短 `nanosleep` 实现 POSIX 语义（不靠内核
/// 阻塞，避开阻塞 syscall 的“从头重放”与 trap 出口投递之间的竞态）。
pub const SYS_SIGSUSPEND_HIT: u32 = 701;

// ---- 文件与目录 ----
pub const SYS_READ: u32 = 3;
pub const SYS_WRITE: u32 = 4;
pub const SYS_OPEN: u32 = 5;
pub const SYS_CLOSE: u32 = 6;
pub const SYS_LINK: u32 = 9;
pub const SYS_UNLINK: u32 = 10;
pub const SYS_CHDIR: u32 = 12;
pub const SYS_FCHDIR: u32 = 13;
pub const SYS_MKNOD: u32 = 14;
pub const SYS_CHMOD: u32 = 15;
pub const SYS_CHOWN: u32 = 16;
pub const SYS_LSEEK: u32 = 19;
pub const SYS_ACCESS: u32 = 33;
pub const SYS_SYMLINK: u32 = 57;
pub const SYS_READLINK: u32 = 58;
pub const SYS_UMASK: u32 = 60;
pub const SYS_FSTAT: u32 = 62;
pub const SYS_FCNTL: u32 = 92;
pub const SYS_FSYNC: u32 = 95;
pub const SYS_FCHOWN: u32 = 123;
pub const SYS_FCHMOD: u32 = 124;
pub const SYS_RENAME: u32 = 128;
pub const SYS_FTRUNCATE: u32 = 130;
pub const SYS_FLOCK: u32 = 131;
pub const SYS_MKDIR: u32 = 136;
pub const SYS_RMDIR: u32 = 137;
pub const SYS_GETDENTS64: u32 = 156;
pub const SYS_GETCWD: u32 = 203;
pub const SYS_FSTATAT: u32 = 493;
pub const SYS_MKDIRAT: u32 = 496;
pub const SYS_OPENAT: u32 = 499;
pub const SYS_RENAMEAT: u32 = 501;
pub const SYS_UNLINKAT: u32 = 503;
pub const SYS_FUTIMENS: u32 = 546;
pub const SYS_UTIMENSAT: u32 = 547;
/// close_range(2)：Forma 原生号，归文件操作组（720 块，720-725 已用）。
/// sudo-rs mark_fds_as_cloexec 依赖。
pub const SYS_CLOSE_RANGE: u32 = 726;
pub const SYS_STAT_META: u32 = 656;
pub const SYS_FSTAT_META: u32 = 657;
/// 扩展 stat：返回 `Statx`（稳定 inode、nlink、类型、dev/blocks）。
/// 旧的 40 字节 `SYS_STAT_META`/`SYS_FSTAT_META` 保留兼容，libsystem 优先用 statx。
pub const SYS_STATX: u32 = 942;
pub const SYS_FSTATX: u32 = 943;
pub const SYS_FSTATATX: u32 = 944;
/// 快照式 A/B：更新开始（给当前良好状态打快照）→ 更新写入 → 提交
/// （给新状态打快照并标记待确认）→ 启动自检通过后 confirm。
/// 连续两次启动未 confirm 会自动回退到上一快照。
pub const SYS_BOOT_UPDATE_BEGIN: u32 = 945;
pub const SYS_BOOT_UPDATE_COMMIT: u32 = 946;
pub const SYS_BOOT_CONFIRM: u32 = 947;
pub const SYS_BOOT_STATUS: u32 = 948;
/// 只读快照视图：打开某快照（当前根 FS 保持读写），从视图读文件。
pub const SYS_SNAP_VIEW_OPEN: u32 = 949;
pub const SYS_SNAP_VIEW_CLOSE: u32 = 950;
/// snap_view_read(id, path_ptr, offset, buf_ptr, len) → 字节数 / -errno
pub const SYS_SNAP_VIEW_READ: u32 = 951;
/// 异步文件 I/O（显式提交/完成；POSIX read/write 不变）。
/// submit(fd, op, offset, buf, len, completion_port_fd) → request id
pub const SYS_AIO_SUBMIT: u32 = 952;
pub const SYS_AIO_CANCEL: u32 = 953;
/// poll(max) → 本次驱动的完成数；完成记录发到 submit 指定的端口。
pub const SYS_AIO_POLL: u32 = 954;
/// spawn(path, argv, envp, uid, gid) → child pid。
///
/// 与服务管理同一层的**进程原语**：在新地址空间里直接装载 ELF 并返回
/// pid，避免 fork 的 COW 页表克隆（sysmgr 拉服务的主要启动开销）。
/// argv/envp 语义同 execve；uid/gid 由内核在进入用户态前一次性安装
/// （调用者必须是 root）。fd 0/1/2 从父进程继承。
pub const SYS_SPAWN: u32 = 955;
pub const SYS_CREAT: u32 = 720;
pub const SYS_STAT: u32 = 721;
pub const SYS_LCHOWN: u32 = 722;
pub const SYS_FACCESSAT: u32 = 723;
pub const SYS_FCHMODAT: u32 = 724;
pub const SYS_FCHOWNAT: u32 = 725;

// ---- fd 管理与多路复用 ----
pub const SYS_DUP: u32 = 41;
pub const SYS_PIPE: u32 = 42;
pub const SYS_IOCTL: u32 = 54;
pub const SYS_DUP2: u32 = 90;
pub const SYS_SELECT: u32 = 93;
pub const SYS_POLL: u32 = 209;

// ---- 信号 ----
pub const SYS_KILL: u32 = 37;
pub const SYS_SIGACTION: u32 = 46;
pub const SYS_SIGPROCMASK: u32 = 48;
pub const SYS_SIGRETURN: u32 = 103;
pub const SYS_SIGNAL_CREATE: u32 = 688;
pub const SYS_SIGNAL_POST: u32 = 689;
pub const SYS_SIGNAL_WAIT: u32 = 690;
pub const SYS_SIGNAL_TRYWAIT: u32 = 691;
pub const SYS_SIGRESTORER: u32 = 692;
/// sigqueue(pid, sig, sigval)：带值投递（POSIX.1b 实时信号的基础）。
/// `sigval` 按 8 字节整数传递；标准信号不排队，同号只保留最近一次的值。
pub const SYS_SIGQUEUE: u32 = 693;
/// sigevent(pid, sig, value, code)：完成事件投递（timer/mq/aio 共用）。
/// `code` ∈ {SI_TIMER, SI_MESGQ, SI_ASYNCIO, SI_QUEUE, SI_USER}；
/// 与 SIGQUEUE 同一通道，只改 `si_code`，不新增特权路径。
pub const SYS_SIGEVENT: u32 = 694;

// ---- 时间 ----
pub const SYS_CLOCK_GETTIME: u32 = 232;
pub const SYS_NANOSLEEP: u32 = 240;
pub const SYS_TIMERFD_CREATE: u32 = 704;
pub const SYS_TIMERFD_SETTIME: u32 = 705;
pub const SYS_TIMERFD_GETTIME: u32 = 706;
pub const SYS_CLOCK_NANOSLEEP: u32 = 707;

// ---- 调度 ----
pub const SYS_SCHED_SETPARAM: u32 = 327;
pub const SYS_SCHED_GETPARAM: u32 = 328;
pub const SYS_SCHED_SETSCHEDULER: u32 = 329;
pub const SYS_SCHED_GETSCHEDULER: u32 = 330;
pub const SYS_SCHED_YIELD: u32 = 331;
pub const SYS_SCHEDSTAT: u32 = 752;
pub const SYS_SCHED_SETAFFINITY: u32 = 753;
pub const SYS_SCHED_GETAFFINITY: u32 = 754;
pub const SYS_LAST_SCHED: u32 = 755;

// ---- 终端与会话 ----
pub const SYS_GETPGRP: u32 = 81;
pub const SYS_SETPGID: u32 = 82;
pub const SYS_SETSID: u32 = 147;
pub const SYS_GETPGID: u32 = 207;
pub const SYS_GETSID: u32 = 310;
pub const SYS_PTY_ALLOC: u32 = 736;
pub const SYS_PTY_QUERY: u32 = 737;
pub const SYS_PTY_OPEN_SLAVE: u32 = 738;
pub const SYS_CONSOLE_WRITE: u32 = 739;
pub const SYS_TTY_COL: u32 = 740;
pub const SYS_TCGETPGRP: u32 = 741;
pub const SYS_TCSETPGRP: u32 = 742;
pub const SYS_SYSTEM_WRITE: u32 = 743;
/// 显示子系统(744-759)。架构(用户拍板 2026-10-09):字体渲染(解析/
/// 光栅化)、字形 alpha 位图 LRU(glyph_store)、宽字符判定全部在用户态
/// (libsystem 进程内字体栈);内核不存任何字形/位图,只提供"纯像素搬运"
/// 显示服务。744/745(旧 glyph_put/glyph_clear)已随内核字形仓库一并
/// 移除,编号保留不复用。
///
/// fb_info(out48) → 显示几何 + 内核 console 光标(接管续显用)。
///   out 布局(48B,全部 u32 LE): [0]width [4]height [8]stride
///   [12]cell_w [16]cell_h [20]cols [24]rows [28]margin [32]font_px
///   [36]flags(bit0=bgr) [40]cursor_row [44]cursor_col;无 framebuffer
///   返回 -1。
/// fb_blit(x|y<<32, w|h<<32, pixels) → 把用户态合成好的 u32 像素块
///   写入 framebuffer(含 virtio 双缓冲与 flush_rect);越界 EINVAL。
/// fb_takeover() → 用户态 console 渲染器接管显示:此后内核 console
///   的 GPU 镜像与硬件光标停用(串口/boot log 照旧),GPU 由接管方独占。
///   独占语义:已归属其他进程时返回 -16(EBUSY),调用方回退 fd1 由
///   属主渲染;接管进程退出时内核自动释放归属。
/// fb_release() → 接管方主动归还显示归属(字体加载失败回退内核
///   维护 console 的路径);非属主调用为无害 no-op。
pub const SYS_FB_INFO: u32 = 746;
pub const SYS_FB_BLIT: u32 = 747;
pub const SYS_FB_TAKEOVER: u32 = 748;
pub const SYS_FB_RELEASE: u32 = 749;
/// fb_snapshot(out, len) → 导出内核维护 console 的 cells 网格(码点+attr,
/// 每格 8B:u32 LE 码点 + u32 LE attr,共 cols*rows 格)。接管方用它把屏幕
/// 历史种子进自己的网格——接管不清屏,新输出从内核光标处流式续写
/// (2026-10-10 用户要求:CJK 流式输出,不能清掉以往记录)。len 不足 -22;
/// 无 framebuffer -1。
pub const SYS_FB_SNAPSHOT: u32 = 750;
/// fb_map(reserved=0) → 把扫描输出的 DMA 后备缓冲**以可读写页映射进当前进程**，
/// 返回用户 VA（0 或负 errno = 失败）。仅显示属主（接管方）可调用：像素写进去
/// 就是写进 GPU 正在扫描的那块内存，合成器于是可以"直写 framebuffer"，省掉
/// 一次 copy_from_user + 一次 fb memcpy。
pub const SYS_FB_MAP: u32 = 756;
/// fb_flush(x|y<<32, w|h<<32) → 把这块矩形推给 GPU（TRANSFER_TO_HOST_2D +
/// RESOURCE_FLUSH，一次同步命令）。与 fb_blit 的分工：fb_blit 是"搬像素"，
/// fb_flush 是"像素已经在 framebuffer 里，只上屏"。同一批可多次 flush，
/// 内核按并集记账；非属主返回 -16。
pub const SYS_FB_FLUSH: u32 = 757;
/// fb_vblank(period_ns|out, len) → 合成器的**显示时钟**。24B 出参：
/// `seq:u64`（自帧缓冲启用以来的显示周期数）、`period_ns:u64`（当前周期）、
/// `next_ns:u64`（下一个周期边界的单调时间，ns）。
///
/// 真硬件上这个边界来自 CRTC vblank 中断；现在（virtio-gpu/QEMU）没有
/// vsync 事件，内核用"锚点 + 整数周期"合成一条**相位稳定**的时钟：
/// 合成器按 `next_ns` 对齐，而不是每次 `now + 16ms`（后者会把每帧的
/// 合成耗时叠进间隔，节奏越跑越飘）。arg0 = 0 表示沿用内核当前周期；
/// 非 0（≥1000ns）则改周期（120Hz 屏之类）。无 framebuffer 返回 -1，
/// out 不足 24B 返回 -22。
pub const SYS_FB_VBLANK: u32 = 758;
/// fb_cursor_img(buf, len|hot_x<<32, hot_y) → 把一张位图送进**硬件光标平面**。
/// 位图固定 64×64、每像素 `0xAARRGGBB`（B8G8R8A8_UNORM，alpha 有效），
/// `len` 必须正好 16384；`hot_x/hot_y` 是热点在位图里的坐标（箭头 (0,0)、
/// I 形 (13,13)）。返回 0 = 已经换到平面上（此后指针由显示控制器的平面
/// 画，合成器不再把它画进 scanout），-1 = 没有硬件光标平面（调用方退回
/// 软件 sprite），-22 = len 不对，-14 = 用户缓冲读不出来。
pub const SYS_FB_CURSOR: u32 = 759;
/// fb_cursor_move(x|y<<32, visible) → 只搬平面位置（每次鼠标移动一条，
/// 不碰 scanout、不碰合成）。visible=0 收起指针。返回 0 / -1（无平面）。
pub const SYS_FB_CURSOR_MOVE: u32 = 760;
/// scanout_bind(fd, stride) → 把一块**客户端 shm**（fd = `SYS_SHM_CREATE` 的
/// cap）直接 attach 成 scanout 0 的资源：宿主从这块客机物理内存取像素，
/// 合成器**不再往 framebuffer 里 memcpy**（真零拷贝，§6.23）。
///
/// 前置条件：调用者必须是显示属主（同 `SYS_FB_TAKEOVER`）；shm 必须是一段
/// **连续物理帧**（`SYS_SHM_CREATE` 默认就是），散页区域返回 -95(EOPNOTSUPP)
/// 让调用方退回 memcpy 直扫；`stride` 必须是 4 的倍数，行数由区域大小 ÷
/// (stride×4) 推出。成功后 scanout 0 指着这块缓冲，`SYS_FB_FLUSH` 不再有意义，
/// 改用 `SYS_SCANOUT_FLUSH`。返回 0；-16 已有绑定；-22 参数不对；-5 设备拒绝。
pub const SYS_SCANOUT_BIND: u32 = 764;
/// scanout_flush(x|y<<32, w|h<<32) → 只把这块矩形从客户端缓冲推到宿主纹理
/// （TRANSFER_TO_HOST_2D + RESOURCE_FLUSH）。与 `SYS_FB_FLUSH` 的区别是
/// **源**：这条读的是 `SYS_SCANOUT_BIND` 绑定的那块 shm，不读 framebuffer。
pub const SYS_SCANOUT_FLUSH: u32 = 765;
/// scanout_unbind() → 把 scanout 0 还给 framebuffer 资源并销毁临时资源。
/// 解绑后 framebuffer 里是**旧像素**（直扫期间没人写它），调用方必须整屏重画。
pub const SYS_SCANOUT_UNBIND: u32 = 766;
/// gbuf(op, a, b, c, d) → **GPU 可见缓冲**（§6.28）。合成器把客户端的一块
/// 连续 shm 挂成一张独立纹理资源，之后可以用 `op=1` 只推变化矩形上屏，
/// 不必每帧从客机内存 memcpy 进 framebuffer。
///
/// 与 `SYS_SCANOUT_BIND` 的分工：那条是"整块屏幕的源，全局唯一"；这条是
/// "某个窗口的一块缓冲，可以有很多块同时存在"。
///
/// - `op=0 ATTACH`：`a` = shm cap、`b` = `w | h<<32`、`c` = `stride`、
///   `d` = format（1=XRGB8888，2=ARGB8888）。成功返回**资源 id（>0）**。
///   `-95` = 宿主建不出纹理（调用方退回纯内存缓冲，功能不受影响）；
///   `-22` 参数、`-9` cap 不是 shm、`-16` 不是显示属主、`-12` 资源 id 用尽。
/// - `op=1 FLUSH`：`a` = rid、`b` = `x | y<<32`、`c` = `w | h<<32`。返回 0。
/// - `op=2 DETACH`：`a` = rid。返回 0。
///
/// 权限同 `SYS_SCANOUT_BIND`：只有显示属主能建/推/销毁。
pub const SYS_GBUF: u32 = 767;
// 751/752 分别已被 SYS_FB_SNAPSHOT / SYS_SCHEDSTAT 占用（`build.js verify`
// 的编号唯一性门禁抓到过一次碰撞，见 2026-12-09）；756/757 紧接
// SYS_LAST_SCHED(755) 之后的空槽，744/745 是 GL YPH 废止槽位，按约定不复用。
// 744 SYS_GLYPH_PUT   — removed(字形仓库移除,勿复用编号)
// 745 SYS_GLYPH_CLEAR — removed

// ---- 端口 IPC ----
pub const SYS_PORT_CREATE: u32 = 768;
pub const SYS_PORT_SEND: u32 = 769;
pub const SYS_PORT_RECV: u32 = 770;
pub const SYS_PORT_POLL: u32 = 771;
pub const SYS_PORT_TRYRECV: u32 = 772;
pub const SYS_PORT_ACCEPT: u32 = 773;
pub const SYS_PORT_SETOPT: u32 = 774;
/// 带超时的接收（毫秒；0 = 立即返回，等价 tryrecv）。同步 RPC 等回复用。
pub const SYS_PORT_RECV_TIMEOUT: u32 = 775;
/// 扩展创建（Phase F）：flags 位 0 = 抢占式并发流（root-only）。
pub const SYS_PORT_CREATE_EX: u32 = 776;
/// 按带发送（Phase F）：band>0 需 root 且端口为抢占式；band=0 等价 send。
pub const SYS_PORT_SEND_EX: u32 = 777;
/// 最近一次出队消息的发送者 pid（`arg0`=recv cap fd，`arg1`=u32 输出）。
/// 用于共享服务端口上按消息区分客户端（wire 的 compd 多客户端回复）。
/// 返回 0 = 已写入；-ESRCH = 还没收到过消息；-EBADF = 不是 recv 端口。
pub const SYS_PORT_PEER: u32 = 778;

// ---- wire 消息头里的"内核盖章位" ----
//
// 端口开 `PORT_OPT_WIRE_SENDER`（见 774 的选项号表）后，内核在 `port_send`
// 收下消息的同一刻把发送者 pid 写进消息头 `sender` 字段：客户端伪造不了，
// 接收方（compd）也不必为每条消息再发一次 `SYS_PORT_PEER`——共享服务端口
// 上每条消息都多付一次 syscall，150 条/秒就是 150 次额外陷出。
//
// 布局（与 `libwire::proto::WireHdr` 逐字节一致，改一处必须三处同改）：
//   [0]op u16 [2]flags u16 [4]object u32 [8]seq u32 [12]len u32
//   [16]capcnt u8 [17]rsv[3] [20]epoch u32 [24]sender u32 → 28B
pub const WIRE_HDR_LEN: u32 = 28;
pub const WIRE_HDR_SENDER_OFF: u32 = 24;

// ---- 输入面：**只有一条**，内核解码后的字节 ----
//
// 760 曾用于"原始 Set-1 scancode 队列"（用户态自己建行编辑用）。那是第二套
// 键盘逻辑，已整体删除；**760 保留不复用**，避免与旧二进制撞号。
/// 761: 弹一个**已解码**键盘字节（与 tty 读的 UTF-8 环同一份解码结果）。
/// GUI 会话用它取键，不再在用户态重复解码 scancode。空队列 -EAGAIN。
pub const SYS_INPUT_BYTE_POP: u32 = 761;

// ---- 会话锁（W-c：sessiond 持锁，compd 读；锁屏的唯一真相） ----
/// `session_lock(op)`：op 0 = 查询（返回 0/1），1 = 锁定，2 = 解锁
/// （1/2 仅 root，sessiond 由 sysmgr 以 root 起）。成功返回 0，失败负 errno。
pub const SYS_SESSION_LOCK: u32 = 763;

// ---- 命名空间 ----
pub const SYS_NS_CREATE: u32 = 784;
pub const SYS_NS_REGISTER: u32 = 785;
pub const SYS_NS_REGISTER_NAMED: u32 = 786;
pub const SYS_NS_UNREGISTER: u32 = 787;
pub const SYS_NS_LOOKUP: u32 = 788;
pub const SYS_NS_LOOKUP_IN: u32 = 789;
pub const SYS_NS_LIST: u32 = 790;
/// 注册 watch 端口：登记/注销/信息变更以记录形式投递到该端口。
pub const SYS_NS_WATCH: u32 = 791;
/// 设置服务条目的类别与元数据（触发 watch 通知）。
pub const SYS_NS_SET_INFO: u32 = 792;
/// 列出服务条目（含 kind/port/meta，128B/条；Phase Q 原生 roster）。
pub const SYS_NS_LIST_EX: u32 = 793;

// ---- devmgr 设备服务（syscall 编号 800–811 保持稳定）----
pub const SYS_DEVMGR_DEVLIST: u32 = 800;
pub const SYS_DEVMGR_DRIVER_REGISTER: u32 = 801;
pub const SYS_DEVMGR_DRIVER_HEARTBEAT: u32 = 802;
pub const SYS_DEVMGR_DRIVER_UNREGISTER: u32 = 803;
pub const SYS_DEVMGR_EVENTS: u32 = 804;
pub const SYS_DEVMGR_HB_AGE: u32 = 805;
pub const SYS_DEVMGR_SET_STATE: u32 = 806;
pub const SYS_DEVMGR_SHM_CREATE: u32 = 807;
pub const SYS_DEVMGR_ATTACH: u32 = 808;
pub const SYS_DEVMGR_LOOKUP: u32 = 809;
pub const SYS_DEVMGR_SVC_REGISTER: u32 = 810;
pub const SYS_DEVMGR_SVC_QUERY: u32 = 811;
/// kmod 装载状态（文本行；只读）。`buf` 可为 0 查询所需长度。
pub const SYS_KMOD_STATUS: u32 = 812;
/// 运行时装载一个尚未占用的 kmod slot（root；unload 尚未支持）。
pub const SYS_KMOD_LOAD: u32 = 813;
/// 运行时卸载一个空闲 kmod（root；需要驱动 shutdown 回调）。
pub const SYS_KMOD_UNLOAD: u32 = 814;
/// 内核 kmod 设备绑定/解绑/重置（按设备名映射到 kmod）。
pub const SYS_KMOD_BIND: u32 = 815;
pub const SYS_KMOD_UNBIND: u32 = 816;
pub const SYS_KMOD_RESET: u32 = 817;

// ---- 动态装载 ----
pub const SYS_RTLD_ENTER: u32 = 832;
pub const SYS_RTLD_EPOCH: u32 = 833;
pub const SYS_RTLD_MAP_LIBRARY_PAGE: u32 = 834;
pub const SYS_RTLD_MAP_SHARED_IMAGE_PAGE: u32 = 835;
pub const SYS_RTLD_REGISTER_TLS: u32 = 836;
pub const SYS_RTLD_UNREGISTER_TLS: u32 = 837;
pub const SYS_RTLD_ROLLBACK_TLS: u32 = 838;
pub const SYS_RTLD_TLS_MODULE_OFFSET: u32 = 839;
pub const SYS_RTLD_REGISTER_FINI: u32 = 840;
/// 批量只读页安装：一次路径解析，将 [file_offset, file_offset+count*PAGE)
/// 的系统库只读页安装到 [target, target+count*PAGE)，帧来自内核跨进程
/// 共享缓存。count 上限 512。
pub const SYS_RTLD_MAP_LIBRARY_PAGES: u32 = 841;
/// 同上，但源页取自打包共享镜像的 packed_offset（内核校验 .map 索引
/// 中 path+offset+len 的覆盖关系）。
pub const SYS_RTLD_MAP_SHARED_IMAGE_PAGES: u32 = 842;

// ---- 能力与安全 ----
// 848 是 Linux capget/capset 风格的“创建能力”号；Forma 的能力只能由
// open/pipe/socket 等对象创建点派生，不存在独立 CAP_CREATE 调用，故删除。
pub const SYS_CAP_CLONE: u32 = 849;
pub const SYS_CAP_CLOSE: u32 = 850;
pub const SYS_CAP_RESTRICT: u32 = 851;
pub const SYS_CAP_GRANT: u32 = 852;
pub const SYS_CAP_REVOKE: u32 = 853;
pub const SYS_CAP_TRANSFER: u32 = 854;
pub const SYS_CAP_QUERY: u32 = 855;
pub const SYS_CAP_GET_TYPE: u32 = 856;
pub const SYS_CAP_CLONE_RIGHTS: u32 = 857;
pub const SYS_SANDBOX_CREATE: u32 = 858;
pub const SYS_SANDBOX_ENTER: u32 = 859;
pub const SYS_SANDBOX_SET_POLICY: u32 = 860;
pub const SYS_SANDBOX_QUERY_POLICY: u32 = 861;
pub const SYS_AUDIT_OPEN: u32 = 862;
pub const SYS_AUDIT_READ: u32 = 863;
pub const SYS_AUDIT_SET_FILTER: u32 = 864;
pub const SYS_CRED_GET: u32 = 865;
// 866–869（CRED_SET/GROUP_GET/GROUP_SET/SECUREBITS）是早期 Linux 概念占位：
// Forma 的凭据修改由 SETRESUID/SETRESGID/SETREUID/SETREGID + SETGROUPS/
// GETGROUPS 完成，securebits 不在能力模型内。号段保留但不再声明/分派。
pub const SYS_PRIVILEGE_DROP: u32 = 870;

// POSIX 身份三元组（ruid/euid/suid + rgid/egid/sgid + 补充组）
pub const SYS_GETEUID: u32 = 871;
pub const SYS_GETEGID: u32 = 872;
pub const SYS_GETGROUPS: u32 = 873;
pub const SYS_SETGROUPS: u32 = 874;
pub const SYS_SETEUID: u32 = 875;
pub const SYS_SETEGID: u32 = 876;
pub const SYS_SETREUID: u32 = 877;
pub const SYS_SETREGID: u32 = 878;
pub const SYS_SETRESUID: u32 = 879;
pub const SYS_SETRESGID: u32 = 880;
pub const SYS_GETRESUID: u32 = 881;
pub const SYS_GETRESGID: u32 = 882;

// ---- 存储宗卷管理（P1：/Volumes 自动挂载体系，root 权限） ----
pub const SYS_VOL_MOUNT: u32 = 883;   // mount(disk) → /Volumes/diskN 自动命名
pub const SYS_VOL_UMOUNT: u32 = 884;  // umount(name_ptr) 卸载并冲缓存
pub const SYS_VOL_NAME: u32 = 885;    // vol_name(disk, buf, max) 查询卷的挂载点名
pub const SYS_FS_MKFS: u32 = 886;     // mkfs(kind_ptr, disk) 格式化数据盘(FAT32/exFAT)
pub const SYS_VOL_SCAN: u32 = 887;    // scan() USB 热插拔对账(devmgr 周期调用)
pub const SYS_POINTER_POLL: u32 = 888; // pointer_poll() 取最新定位报表并渲染指针(devmgr 周期调用)
/// 单进程结构化查询（root-only；sysmgr 服务 /proc/<pid> 用）：
/// (pid, out) → out 记录 [0..32) name [32] state [36..40) ppid
/// [40..44) pgid [44..48) sid [48..52) tty [52..56) threads [56..60) prio
/// [60..184) cwd（NUL 结尾路径）。
/// （曾误占 886 与 SYS_FS_MKFS 撞号——内核分派先命中 FS 侧，本臂成死代码）
pub const SYS_PROC_INFO: u32 = 889;
/// 单进程环境块拷贝（root-only）：(pid, out, out_len) → 字节数。
/// （曾误占 887 与 SYS_VOL_SCAN 撞号，同上）
pub const SYS_PROC_ENV: u32 = 890;

// ---- 用户态驱动框架（UDRV：usbdrv 服务进程专用，root） ----
// 891/893/895-898 预留(原 UDRV 块请求/传输协议已随 MSC 类驱动内核态化移除;
// USB 盘与 AHCI 同层,块层直连,见 blkcache 存储注册表)
pub const SYS_UDRV_HID_READ: u32 = 892;        // hid_read(kind*, buf*) → 原始 HID 报表弹出
pub const SYS_UDRV_INPUT_INJECT: u32 = 894;    // input_inject(kind, ptr, len) → 内核输入路径
pub const SYS_UDRV_DBG_PRINT: u32 = 899;       // dbg_print(ptr,len) 驱动调试串口(临时;root only)
// 用户态 PCI/DMA 驱动原语（root only；见 docs/architecture/NETWORK.md）
pub const SYS_UDRV_PCI_INFO: u32 = 901;        // pci_info(vendor, device, index, out*) → bdf/负错误
pub const SYS_UDRV_DOMAIN_CREATE: u32 = 902;   // domain_create(bdf) → 0/负错误
pub const SYS_UDRV_MMIO_MAP: u32 = 903;        // mmio_map(bdf, bar, len) → user VA/负错误
pub const SYS_UDRV_DMA_ALLOC: u32 = 904;       // dma_alloc(pages, bdf, va*, iova*) → 0/负错误
pub const SYS_UDRV_IRQ_SUBSCRIBE: u32 = 905;   // irq_subscribe(bdf, port_fd=0) → vector/负错误（thread-wake）
// 937 已退役：曾为 SYS_UDRV_IRQ_WAIT（thread-wake 等待），端口事件是唯一
// 中断等待模式；不再保留该 ABI。
pub const SYS_UDRV_PCI_CFG_READ: u32 = 906;    // pci_cfg_read(bdf, off, width=1|2|4) → value/负错误
pub const SYS_UDRV_PCI_CFG_WRITE: u32 = 907;   // pci_cfg_write(bdf, off, width, value) → 0/负错误
// 设备所有权（macOS IOKit 风格：devmgr 授权，驱动 claim，一个 BDF 一个 owner）
pub const SYS_UDRV_DEVICE_GRANT: u32 = 909;    // device_grant(bdf, driver_name_ptr) → 0/负错误（root）
pub const SYS_UDRV_DEVICE_CLAIM: u32 = 910;    // device_claim(bdf) → 0/负错误（进程名须与策略一致）
pub const SYS_UDRV_DEVICE_RELEASE: u32 = 911;  // device_release(bdf) → 0/负错误（owner 或 root）
pub const SYS_UDRV_DMA_FREE: u32 = 912;        // dma_free(va, pages) → 0/负错误（撤用户映射+域映射+还帧）
pub const SYS_UDRV_DMA_SYNC: u32 = 913;        // dma_sync(va, pages) → 0/负错误（x86 一致，空操作）
// 热插拔授权：devmgr bind 时按 PCI 基类给该类所有设备写策略。
pub const SYS_UDRV_DEVICE_GRANT_CLASS: u32 = 914; // device_grant_class(pci_class, name_ptr) → 命中数/负错误
pub const SYS_NET_RES_DELIVER: u32 = 936;      // net_res_deliver(ptr, len) → 0/负错误（网络设备 claim owner）
pub const SYS_MOUNT: u32 = 940;                // mount(path, kind) → 0/负错误（root；kind 0..3）
pub const SYS_UMOUNT: u32 = 941;               // umount(path) → 0/负错误（root）

pub mod udrv {
    /// 服务能力命名空间：`bus 0xFE` 不对应真实 PCI 设备，`0xFE00 | id`
    /// 表示"类能力"（例如 HID 消费面）。`DEVICE_GRANT/CLAIM` 可以授权它，
    /// 硬件原语（域/MMIO/DMA/IRQ/配置空间）一律拒绝这个命名空间。
    pub const AUTHORITY_BASE: u16 = 0xFE00;
    /// HID 类消费面（usbdrv）：读内核 HID 报表 + 注入输入事件。
    pub const AUTHORITY_HID: u16 = AUTHORITY_BASE | 0x0C;

    pub fn is_authority(bdf: u16) -> bool {
        (AUTHORITY_BASE..AUTHORITY_BASE + 0x100).contains(&bdf)
    }

    /// PCI 设备信息（SYS_UDRV_PCI_INFO 输出）。
    #[repr(C)]
    pub struct PciInfo {
        pub bdf: u16,
        pub vendor: u16,
        pub device: u16,
        pub irq: u8,
        pub _pad: u8,
        /// 每个 BAR 的物理基址（mem BAR；I/O BAR 为 0）。
        pub bar: [u64; 6],
        /// 每个 BAR 的长度（字节）。
        pub bar_len: [u32; 6],
    }
}

// ---- 网络（预留，实现时启用） ----
pub const SYS_RECVMSG: u32 = 27;
pub const SYS_SENDMSG: u32 = 28;
pub const SYS_RECVFROM: u32 = 29;
pub const SYS_ACCEPT: u32 = 30;
pub const SYS_GETPEERNAME: u32 = 31;
pub const SYS_GETSOCKNAME: u32 = 32;
pub const SYS_SOCKET: u32 = 97;
pub const SYS_CONNECT: u32 = 98;
pub const SYS_SEND: u32 = 101;
pub const SYS_RECV: u32 = 102;
pub const SYS_BIND: u32 = 104;
pub const SYS_SETSOCKOPT: u32 = 105;
pub const SYS_LISTEN: u32 = 106;
pub const SYS_GETSOCKOPT: u32 = 118;
pub const SYS_SENDTO: u32 = 133;
pub const SYS_SHUTDOWN: u32 = 134;
pub const SYS_SOCKETPAIR: u32 = 135;

// ---- 网络辅助 ----
// getifaddrs 需要用户态 netstack 的接口表；内核没有第二份网卡清单，
// 因此删除该占位（666 保留不复用）。if_nametoindex 只对内核确定的
// loopback("lo" → 1) 成立，其余返回 ENODEV。
pub const SYS_IF_NAMETOINDEX: u32 = 667;

// ---- IOQ 统一 I/O 提交原语（908-915 段） ----
pub const SYS_IOQ_SUBMIT: u32 = 908;
// 909/910 保留（v1 的 Signal 完成/查询已撤销，完成统一走端口 CQE）。

// IoqOpV2 操作类别（32B 布局，见 sys_ioq.rs 的 IOQ_OP_SIZE）。
pub const IOQ_OP_SEND: u32 = 0;
pub const IOQ_OP_RECV: u32 = 1;
pub const IOQ_OP_DOORBELL: u32 = 2;
pub const IOQ_OP_V2_SIZE: u32 = 32;

// ---- 块级快照(与文件系统解耦的 CoW 日志) ----
pub const SYS_SNAP_CREATE: u32 = 727;
pub const SYS_SNAP_LIST: u32 = 728;
pub const SYS_SNAP_RESTORE: u32 = 729;
pub const SYS_SNAP_DELETE: u32 = 730;
pub const SYS_BLK_FLUSH: u32 = 731;
pub const IOQ_MAX_BATCH: u32 = 16;

// ---- Bundle 包管理（内核 BundleRegistry，924-935） ----
// 注册表由内核 RwLock 保护；prepare/commit/uninstall 走写锁，query/list/verify 走读锁。
pub const SYS_BUNDLE_PREPARE: u32 = 924;        // 暂存 manifest + 内核态 Ed25519 验签/全树哈希，返回 token
pub const SYS_BUNDLE_COMMIT: u32 = 925;         // 复核 final_path，分配实例 ID 并写入注册表/active，增 dep_count
pub const SYS_BUNDLE_INSTALL_SYSTEM: u32 = 926; // init/系统升级专用，构造 system=true 条目
pub const SYS_BUNDLE_UNINSTALL: u32 = 927;      // 删除/待卸载；b/c 返回 dep_count 归零的 runtime 列表
pub const SYS_BUNDLE_QUERY: u32 = 928;          // 按 id/bundle_id@version/名称/alias 查询
pub const SYS_BUNDLE_LIST: u32 = 929;           // 枚举所有已注册 bundle
pub const SYS_BUNDLE_VERIFY: u32 = 930;         // 校验 manifest/入口/依赖与文件 checksum
pub const SYS_BUNDLE_SET_FLAGS: u32 = 931;      // 修改 ENABLED/AUTOSTART 等标志位（仅 uid 0）
pub const SYS_BUNDLE_SYSTEM_LEASE: u32 = 932;   // 仅 PID 1：授予/撤销系统升级租约
pub const SYS_BUNDLE_SET_ACTIVE: u32 = 933;     // 显式切换 app active 实例（仅 uid 0）
pub const SYS_BUNDLE_SET_RUNTIME_BINDING: u32 = 934; // 重绑 app 的 runtime 实例并维护 dep_count
pub const SYS_BUNDLE_INSTALL_SYSTEM_INDEX: u32 = 935; // init 专用：从单文件索引批量登记 system bundle

// ---- 扩展文件元数据（Statx，SYS_STATX/FSTATX/FSTATATX） ----
//
// 布局是内核与 libsystem 共用的 `#[repr(C)]` 结构（同一次构建，布局一致）。
// 只承载"内核知道的事实"：类型、稳定 inode、nlink、dev、大小、权限位、
// 时间戳。POSIX `struct stat` 的字段合成在 libsystem 完成。
#[cfg(not(feature = "rustc-dep-of-std"))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Statx {
    pub ino: u64,
    pub size: u64,
    pub blocks: u64,
    pub dev: u32,
    pub rdev: u32,
    pub nlink: u32,
    /// 纯权限位（0o7777），类型在 `kind`。
    pub mode: u32,
    /// `STATX_KIND_*`。
    pub kind: u32,
    pub blksize: u32,
    pub uid: u32,
    pub gid: u32,
    pub atime_sec: i64,
    pub atime_nsec: u32,
    pub mtime_sec: i64,
    pub mtime_nsec: u32,
    pub ctime_sec: i64,
    pub ctime_nsec: u32,
    pub flags: u32,
    pub _reserved: [u64; 4],
}

pub const STATX_KIND_FILE: u32 = 1;
pub const STATX_KIND_DIR: u32 = 2;
pub const STATX_KIND_SYMLINK: u32 = 3;
pub const STATX_KIND_FIFO: u32 = 4;
pub const STATX_KIND_VIRTUAL: u32 = 5;

// 旧 40 字节 wire 的 type 字段只有 is_dir；statx 的 kind 用上面的码。

// ---- FPM 内核 ABI 契约（manifest 校验用） ----
/// 当前内核 ABI 版本：`min_kernel_abi <= KERNEL_ABI_VERSION`。
pub const KERNEL_ABI_VERSION: u16 = 1;
/// 内核仍向后兼容的最低 ABI 版本：`min_kernel_abi >= KERNEL_ABI_MIN_COMPAT`。
pub const KERNEL_ABI_MIN_COMPAT: u16 = 1;
/// 权限模型 schema 版本：`permission_schema <= KERNEL_PERMISSION_SCHEMA`。
pub const KERNEL_PERMISSION_SCHEMA: u16 = 1;
/// 目标架构（manifest.arch 必须完全匹配）。
pub const TARGET_ARCH: &str = "x86_64";

// ---- 预留区（尚未实现，禁止占用） ----
// 883-899  扩展预留
// 900-907  媒体管线预留（共享帧 + devmgr 服务）
// 908-915  IOQ 完成队列（908-910 已实现，911-915 预留）
// 916-923  AI 加速器预留
// 924-932  Bundle 包管理（已分配）

