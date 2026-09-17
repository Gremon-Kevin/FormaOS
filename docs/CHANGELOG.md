## 2026-09-11 — M1 共享内存通道验证 + 键盘输入通路修复

### 新增
- `userspace/libdsm`：共享内存通道库（no_std），`RingHeader`（SPSC 环形缓冲）与
  `FramePoolHeader`（帧池，ready_mask 提交/归还），头统一 64 字节对齐（数据/帧区自偏移 64 起）。
- `userspace/fpstress`：P1 多页共享对象（358/359）+ 帧池满/复用语义压测。
- `userspace/sh/src/kbd.rs`：shell 从驱动输出环 `kbdout` 读键盘（与 login 一致），
  修复登录后 shell 无法输入的问题（原 stdin 为 keybdmgr 空管道）。

### 修复
- libdsm 帧池满判定：`mask == count-1` 会把部分占用（如 0b0011, count=4）误判为满，
  改为 `mask.count_ones() == count`。fpstress/ringstress 均 PASS。

### 验证
- fpstress PASS：创建/attach 2 页共享对象，4 槽帧池 produce/consume/复用全部通过。
- ringstress PASS：MAP_SHARED 环 1000 项跨进程 + 帧池 8 帧顺序消费。
- 键盘通路：login + shell 均从 kbdout 读；QEMU sendkey 注入命令可正常执行。

## 2026-09-11 M4：用户态键盘驱动服务 + 服务表配置化

- 服务/驱动注册改为配置文件驱动：/System/etc/services.conf（name path restart [pipefrom]），
  sysmgr 启动时解析，增删服务只改配置不重编译（boot/image_config.json fixed_files 注入镜像）。
- sysmgr（SysMgr）重写为声明式服务管理器：load_services 解析、build_pipes 预建生产者管道、
  dup2 重定向（pipefrom 语义 = 本服务 stdin 接源服务 stdout）、waitpid 重启循环。
- 内核键盘共享帧 kbdchan：SPSC 环形帧（低 1GiB 恒等映射区，IRQ1 直写）；
  kbdchan::init 修正调用时机（必须在 pmm::init/enable_high_memory 之后，此前插在 PMM 之前导致无帧）。
- syscall 358 dsm_kbd_attach：共享帧登记 anon_shm + VMA 映射（修正 VMA_READ -> READ|WRITE，
  否则用户态写共享帧 SIGSEGV）。
- userspace/keybdmgr：用户态键盘驱动服务（注册 Keyboard 类 -> attach -> 轮询解码 -> 写 stdout）。
- M4 验证通过（串口）：sysmgr loaded 4 services -> keybdmgr registered/attached ->
  login stdin<keybdmgr> 管道收到解码字符 -> root 登录成功 -> shell 交互；drvdemo 崩溃重启循环正常。
﻿
## 2026-09-11 动态虚拟内存压缩池（zram 式）端到端跑通

- 新增内核 LZ4 压缩池：src/core/memory/lz4.rs（no_std block 压缩器）+ swap.rs（PTE_SWAPPED=1<<51 哨兵、SLOT_COUNT=2048、PASS_LIMIT=64、池上限 1/4 物理帧）；sys_swapout(350) 强制换出一轮；缺页 SWAPPED 分支换入。
- swapstress 验证：mmap 32MB 写模式数据 → swapout 换出 64 页 → 读回校验 PASS（8192 pages, swapout=64）。
- 关键修复（本轮定位）：
  1. swap_out_pass 未登记槽 data/len → 换入读到物理 0 垃圾；
  2. 换出未 dec_refcount → free_frame 因 refs≠0 拒绝释放（帧泄漏）；
  3. LZ4 扩展字节编码 bug：token=15 时扩展字节须编码 len-15（字面量/匹配 3 处）；
  4. swap_in 权限恢复不完整 → 按 VMA 完整恢复 WRITABLE/NX（此前只按本次缺页类型，可写页被换入为只读后触发 COW 分支数据破坏/卡死）；
  5. free_slot 极端路径双释放、bad-slot 帧泄漏。
- 换出范围 v1 保守策略：仅 VmaKind::Mmap 匿名独占页（跳过代码/栈/COW/SHM/KSHARED/HUGE）。

## 2026-09-11 压缩池去保守化

- 换出范围放开：Stack 与 Mmap 全部匿名独占页均可换出（不再排除栈）；可换性由 PTE 条件 + 可压缩性把关。
- PASS_LIMIT 64 -> 256（单轮最多换出 1MB）。
- swapstress 增强：连续 4 轮 swapout 验证池持续回收；串口验证 PASS（8192 pages, swapout=1024，多轮含代码/栈页换入）。

## 2026-09-11 DSM M1：ringstress 双进程无锁压测 PASS

- **libdsm**（userspace/libdsm）：SPSC 环形缓冲（AtomicU64 头尾位置 + seq 校验，满/空让权）与帧池（ready_mask 防覆盖、acquire/release）无锁逻辑验证通过：1000 条 seq+payload、8 帧全部正确；串口连跑 3 次 PASS。
- **内核修复**：匿名 MAP_SHARED 跨 fork 懒分配共享缺陷（fork 时未 present 的共享页，父 fork 后写入时子缺页分配私有帧，父子各写各的）——VMA 新增 shm 匿名共享对象 id；新增 ANON_SHM_CACHE（1024 槽）帧登记表，懒分配时以 (shm, 页序号) 解析到同一物理帧；表项不持引用，refcount 归 0 即 stale、解析时视为 miss，无泄漏。swap 换出已排除 PTE_SHM，无交互问题。
- ringstress 调试链：RING_CAP 128→64（2 幂，数据区落页0）、DBG buf hex dump、dbg_put/dbg_num 辅助函数（规避闭包借用冲突）。

## 2026-09-11 M2 设备枚举闭环 + 服务重命名
- DSM M2：内核统一驱动框架（设备表）完成，SYS_DSM_DEVLIST=351 枚举 time/console/ps2kbd/ahci，串口验证 PASS。
- 服务重命名（用户批准）：ssm → sysmgr、dsm → drivermgr（可执行名/命令小写；架构概念 SSM/DSM 保留）。
- dsm_list 工具已加入镜像（forma_std），配套 syscall 351 表格输出。

## 2026-09-11 M3：设备服务管理器闭环（drivermgr）

- 内核设备表 SpinLock 化（TableInner/Slot），新增用户态驱动注册/注销/心跳/事件 ABI：
  - 352 register(name,class)→slot、353 heartbeat(slot)、354 events(buf,max)（24B/条：kind/slot/pid/ts）、
    355 hb_age(slot)、356 unregister(slot)、357 set_state(slot,state)
- 事件队列（64 深度环形）：added/removed/state-changed/faulted，驱动状态变化广播
- 进程退出自动清理：sys_exit → driver_cleanup_pid 回收崩溃驱动槽位，防槽泄漏（M3 关键修复）
- drivermgr 服务：事件轮询 + 心跳监测（300 tick 判僵死 → SIGKILL）+ 周期重枚举（热插拔）
- drvdemo 演示驱动：注册(Audio)→Ready→心跳 500ms→6 次后崩溃，验证 sysmgr 自动重启+槽位复用
- 串口验证：注册→心跳→崩溃→重启→重注册 slot 稳定复用，Removed/Added 事件正确

## 2026-09-12 tty/pty P0+P1 完成（本地构建 build-no-uutils + 串口直验）

### 内核（src/）
- 新增 src/subsystem/ipc/pty.rs：P0 pty 原语，每 pty = slave_rx / master_rx 两个 Port stream；pty_alloc(owner, console)——console 只扫槽位 0（双 tty 防呆），普通扫 1..MAX_PTYS（16）。
- syscall 370 = sys_pty_alloc(path, max_len, flags)，flags&1=console；console 槽位冲突 → EBUSY(-16)，池满 → ENOSPC(-28)。
- ioctl TIOCSPTLCK=0x40045431 / TIOCGPTN=0x80045430；默认 locked（open slave 需先 unlock）。
- CapObject 增 PtyMaster/PtySlave；sys_read/write/open/close/dup/dup2/poll/FIONREAD 接缝补齐。
- sys_read 对 PtyMaster/PtySlave/PipeRead 三分支改 loop + 注册 waiter(ipc_wait_kind=2, ipc_wait_id=port_id) + 双检 + block_and_restart_syscall()——修复阻塞读永久沉睡（wake_port_waiters 之前永不匹配）。

### 用户态（userspace/）
- userspace/libtty：no_std 行规程库（LineState/LineEvent/EchoOp，LINE_MAX）。
- userspace/tty：控制台 pty（syscall3 flags=1）+ kbdout 收编 + libtty 行规程 + ONLCR 输出（\\r\\n 字面量已批量换 \\n 防打出 \\r\\r\\n）。
- userspace/login：迁移 /dev/pts/0 标准 fd（dup2 0/1/2）。
- userspace/sh：删除 kbd 直读/ESC 行编辑，改标准 fd canonical 消费。
- userspace/ptystress：扩展回归 10 项（alloc/locked/unlock/双向/EOF/EOF2/fork 阻塞唤醒/16KB 压力/乱序关闭 100 轮/console 防呆 EBUSY）。
- init 看门狗纳入 tty（WATCHDOG_SERVICES=[sysmgr, tty]）。
- userspace/sysmgr：Service.args 第 6 列 + exec_argv1（login argv[1]=/dev/pts/0）。

### 验证
- run_p0.py：P0 10/10 PASS（_qemu_serial_p0.txt）。
- run_p1_full.py：P1 全 PASS——100 键回显无丢键、ps 多行无丢输出、pwd、退格编辑 abcg（_qemu_serial_p1full.txt）。

### 说明
- P0 文档原写 src/subsystem/vfs/pty.rs，实际落在 src/subsystem/ipc/pty.rs（与 Port/IPC 同层更合理）。
- 用户态 std 运行时架构待决：forma-sys 为 libos syscall 的 #[path] 冗余壳、forma_std_rt 为受限 std 入口，官方 std 移植（forma-rust-std/forma-libc + build-std）已存在但用户程序未迁移——方案待用户拍板。

## 2026-09-12 用户态运行时合并：删除 forma-sys / forma-std-rt，统一 libos(std-entry) + 官方 std

### 背景（用户架构拍板 A 方案）
- forma-sys 是 libos/src/syscall.rs 的 #[path] 纯转发壳（冗余）。
- forma-std-rt 与 libos/rt.rs 高度重复（SAVED_*/args/environ/auxv/arg + C 内存 intrinsic + eh 符号），
  仅多 std 入口钩子（_start std 版 / __forma_std_trampoline / main! 宏 / unwind ABI）。
- 官方 std 移植（cargo build-std + patch libc→forma-libc + rustix/nix/getrandom）本就完整可用，
  用户程序全是 restricted_std（std 程序）；纯 no_std 用户程序只有 dynlinker 一族。

### 变更
- libos/Cargo.toml：新增 feature std-entry（dep:unwinding，unwinding 0.2.10 unwinder+fde-custom）。
- libos/src/std_entry.rs（新）：std 入口——_start 汇编 + __forma_std_trampoline（存栈 →
  __forma_std_init_args（std patch）→ main）+ link() + libos::main! 宏 + FORMA_UNWINDER。
  仅 std-entry 下编译。
- libos/src/rt.rs：_start/__libos_trampoline 静态入口、panic_handler/alloc_error_handler、
  C 内存 intrinsic（memcpy/memset/memmove/memcmp/bcmp/strlen）、rust_eh_personality/_Unwind_Resume
  全部 cfg(not(feature=std-entry))——std 程序由 std/compiler_builtins 提供，避免重复符号；
  新增 pub(crate) save_stack()（静态/std 两入口统一存初始栈）；libc_version_patch() 仅 std-entry。
- libos/src/alloc.rs：#[global_allocator] 与 heap_used() cfg(not(std-entry))（std 程序用 std 分配器）。
- userspace/Cargo.toml：移除 forma-std-rt/forma-sys 成员；删除两目录。
- 33 个用户程序 Cargo.toml：forma-std-rt → libos{features=std-entry}，forma-sys 删除。
- 40 个 src 文件：forma_std_rt::main!/args()/.. → libos::main!/libos::rt::..；forma_sys::syscall/io → libos::syscall/io。
- build.js legacyExcludes：移除已删的 forma-std-rt/forma-sys。

### 验证（全部串口直验）
- build-no-uutils EXIT=0。
- run_p0.py：P0 10/10 PASS（含 console 防呆 EBUSY）。
- run_p1_full.py：P1 全 PASS（100 键回显 / ps 多行 / pwd / 退格编辑 abcg）。
- run_stdhello.py：stdhello（libc 0.2.189: PASS）+ hello PASS——官方 std 程序迁移后正常。

### 分层（定稿）
- libos = no_std 用户态底层（syscall/io/heap/初始栈/入口宏），dynlinker 与 std 程序共用
  （std 程序开 std-entry feature）。
- 官方 std（build-std + forma-libc/rustix/nix/getrandom patch）= 用户程序完整运行时，标准 fn main。
- 用户程序不再依赖 forma-sys / forma-std-rt。

## [2026-09-12] 阶段 2：标准 fn main() 形态（去宏壳 + 强制链接 libos）

### 目标
用户拍板：Std 程序就是标准 Rust 程序——字面 `fn main()`，去掉 `libos::main!` 宏壳。
前提：tty/pty 子系统（P0 内核 pty 原语 + P1 tty 控制台链）已全部完成并串口验证。

### 变更
- 33 个用户程序 main.rs：`fn app_main()` → `fn main()`，删除 `libos::main!(app_main);`。
- aslrprobe/ptracestress：取函数地址处 `app_main as usize` → `main as usize`。
- libos/src/std_entry.rs：删除 main! 宏与 link()。
- 强制链接：33 个 std 程序 main.rs 头部加
  `#[allow(unused_extern_crates)] extern crate libos;`
  ——根因：标准 fn main 程序源码不引用 libos 任何符号时，rustc 把 libos.rlib 剪出链接图
  （链接命令中 liblibos 缺席，_repro_ring.py 复现铁证），导致 _start（ELF 入口）与
  FORMA_UNWINDER（_Unwind_* ABI 提供者，std::sys::personality::gcc 与 std::backtrace 依赖）全部缺源。
  显式 extern crate 声明令 rustc 强制链接 libos，_Unwind_GetIP/Backtrace/GetCFA/... 全部解析。
- dynlinker/dynprog/dynerror（no_std 一族）保持原样，不插 extern crate。

### 排错
- edit 等含 BOM 文件：补丁脚本需 BOM 置文件头、INS 插在文件头连续 inner attribute 之后
  （跳过注释块），否则 rustc 报 `unknown start of token: \u{feff}` /
  `an inner attribute is not permitted in this context`。

### 验证（串口直验，QEMU q35 + 串口 4570）
- build-no-uutils EXIT=0。
- 登录 root/root 后依次运行：stdhello(PASS) / hello / ringstress(PASS) / shmstress(PASS) /
  ptystress(PASS) / devfstest(PASS)——标准 fn main 程序全部正常。
- `rg "libos::main!|fn app_main"` 零残留。

### 结论
用户程序形态定稿：字面标准 `fn main()` + 官方 std；libos 仅作入口/ABI 提供者由
`extern crate libos;` 强制链入。除 dynlinker 一族外无任何宏壳。

## 2026-09-12 阶段 3：运行时合并（一套 target）+ libos 与 std 程序彻底解耦

### 目标
- 合并两套 target（x86_64-forma.json / x86_64-forma-dynamic.json）：全部 std 程序统一走
  dynamic target 构建，一套运行时。
- 按 macOS 模式解耦：_start + Itanium _Unwind ABI 下沉官方 std 移植树 forma-libc
  （承担 libSystem 角色），33 个 std 程序移除 extern crate libos 强制链接。

### 改动
- boot/image_config.json：tools 默认 build_target forma_std → dynamic；
  dynamic_projects 23 → 12 条（移除 11 条 build_std:true 的 std 程序条目）。
- build.js：
  - 新增 ALL_STD_PACKAGES（FORMA_STD + DYNAMIC 去重，过滤非 workspace 成员
    dynprog/dynerror/dynlargeimage/dynlargesymbols）。
  - buildFormaStdPackages 改用 DYNAMIC_TGT + libsystem 链接路径 +
    `-C link-arg=-pie`（对齐 dynamic 组），一次批量构建全部 std 程序。
  - buildDynamicTests 移入 buildUserspace（先构建 libsystem/dynlinker/探针，
    再构建 std 程序，解决 libsystem 依赖顺序）。
  - doDynamicBuild / doBuildNoUutils / buildUserspacePackages 同步调整。
- forma-rust-std/library/forma-libc：
  - 新增 src/entry.rs：FORMA_UNWINDER（#[used] 保活 _Unwind_Backtrace）+
    _start（global_asm）+ __forma_std_trampoline（调 __forma_std_init_args + main）。
  - Cargo.toml 加 unwinding ^0.2.7 依赖（unwinder + fde-custom，与 std 的 unwind crate
    同一约束，解析统一到 0.2.10，避免版本冲突）。
  - lib.rs 挂 entry 模块。
- libos：
  - 删除 std_entry.rs（入口已下沉）；lib.rs 移除 std_entry 模块。
  - Cargo.toml：std-entry feature 改为空开关（仅作 std/no_std 区分，控制 rt.rs 的
    memcpy/panic_handler 是否导出），移除 unwinding 依赖。
- 33 个 std 程序：移除 `extern crate libos;` 强制链接块（脚本批量，32 + stdhello 手动）。
- stdhello：libc 身份探测改为直接 extern forma_libc_version_patch。
- login：libos::rt::args() → std::env::args()（pts 路径参数）。

### 验证（串口直验，QEMU q35 + 串口 4570）
- build-no-uutils EXIT=0（合并后 + 解耦后各一次）。
- 登录 root/root 后依次运行：stdhello(PASS) / hello / ringstress(PASS) / shmstress(PASS) /
  ptystress(PASS) / devfstest(PASS) / ps / swapstress / forktest / sigtest / rtstress 全部 OK。
- `rg "extern crate libos"`（排除 libos/dynlinker 一族）零残留。

### 结论
std 程序 = 标准 Rust 程序 + 官方 std（patch 后），入口与 unwind ABI 由 forma-libc 提供，
程序零认知；libos 仅服务 no_std 一族与仍 use libos 的 std 程序（syscall API）。除 uutils
（仍用 x86_64-forma.json，第三方 coreutils 不动）外仅一套运行时。

## 2026-09-13 阶段 3 补：uutils 统一 dynamic target，x86_64-forma.json 彻底退役

### 改动
- boot/image_config.json：uutils target 切 x86_64-forma-dynamic.json（独立 cargo_target_dir
  third_party/uutils-coreutils/target/forma-dynamic）；删除无消费方的 forma_std target 定义。
- build.js：
  - buildUutils：--target 改 DYNAMIC_TGT；env 加 FORMA_SYSTEM_LIB_DIR + `-C link-arg=-pie`
    （保留 restricted_std cfg，第三方 crate 无法声明该 feature gate）。
  - [2/3] workspace no_std 构建（LEGACY_BUILD_STD_ARGS）同步切 DYNAMIC_TGT。
  - 删除 FORMA_BUILD / FORMA_TGT / FORMA_TARGET_DIR 常量。
- 说明：uutils 与其余程序同用一套 forma std（官方 std + forma-libc patch 后现场构建），
  动态链接运行时由 dynlinker + libsystem 提供，无需保留独立静态 target。

### 验证
- build-no-uutils EXIT=0；串口登录 + stdhello/hello/ringstress/shmstress/ptystress/
  devfstest/ps/swapstress/forktest/sigtest/rtstress 全部 OK（无回归）。
- 注意：third_party/uutils-coreutils 本地为空目录（源码未落地），完整 build（含 uutils）
  会因 manifest 缺失失败——既有环境状态，非本次改动引入；uutils 源码就位后按 dynamic
  target 构建即可。

## 2026-09-13 tty/pty P2：termios ioctl + 信号字符杀前台 pid + raw 模式

- 内核 src/subsystem/ipc/pty.rs：PtyEntry 增加 60B termios（与 forma-libc 同构，cc@17..49/ispeed@52/ospeed@56）+ winsize（默认 80x25）+ fg_pid（slave open 记录，login exec sh 后 pid 不变）；flag 白名单 sanitize；pty_get/set_termios、pty_get/set_winsize、pty_get_fg_pid。
- 内核 sys_ioctl：新增 TCGETS(0x5401)/TCSETS(0x5402)/TIOCSWINSZ(0x5414)/TIOCGPGRP(0x540F)；TIOCGWINSZ 改读槽位（非 pty fd 回退 80x25）。
- 内核 sys_fs.rs：open /dev/pts/N 传 current_pid() 给 pty_slave_open。
- libtty：cc 控制字符表 + apply_termios(lflag, cc)；信号字符判定改查 cc[VINTR/VQUIT/VSUSP]。
- tty 进程：每键处理前 TCGETS 同步行规程（ECHO/ICANON/ISIG/cc）；Signal 事件 → TIOCGPGRP 取前台 pid → kill（^C→SIGINT、^\→SIGQUIT；^Z 仅回显，作业控制留 P3）。
- libos：补 SIGQUIT=3、SIGTSTP=20。
- forma-libc：tcgetattr/tcsetattr 真实现（ioctl 通路）+ TCGETS/TCSETS/TCSETSW/TCSETSF/TIOCGPGRP/TIOCGWINSZ 常量。
- 串口验证（_verify_p2.py，sendkey 登录）：^C 杀前台 shell code=130 → sysmgr 重启 login → 可重新登录；ps/ptystress/devfstest 回归 PASS。
- 说明：v1 kill 单前台 pid（无进程组，P3 引入）；降权（非 root 运行）移 P3；winsize 默认恢复 80x25。

## 2026-09-14 tty/pty P3：作业控制链路修复 + 内核 wait/signal 语义

- 内核 src/subsystem/process/process_types.rs：is_alive() 增加 ProcState::Stopped——stop 是存活态，kill/SIGCONT 对 stopped 进程不再误报 ESRCH（bg/fg 此前全落空）。
- 内核 src/subsystem/syscall/sys_signal.rs：SIGCONT 分支不再提前把线程置 Runnable，只登记 blocked 列表交 wake_thread 统一恢复入队——此前提前改状态导致 wake_thread 的 Blocked 检查失败、线程 Runnable 却不在运行队列，sleep 被 ^Z/bg 后永久卡死。
- 内核 src/subsystem/syscall/sys_proc.rs：sys_waitpid 的 found_child 改为按 wpid 匹配——waitpid(具体 pid) 时若该 pid 已回收/非子进程，立即返回 ECHILD 而非 block_and_restart 永久阻塞（fg 已回收作业曾卡死 shell）。
- sh jobs.rs：job_poll 报告 [N]+ Done 后立即移除作业（不再占用作业号）；新增 job_done()。
- sh command.rs：fg/bg 拒绝已 done 作业，输出 "job already done"。
- 串口验证：^Z→[N]+ Stopped→jobs→bg(SIGCONT 真实恢复 R)→fg(阻塞等待、退出即回收)→jobs 清空；sleep 被停后 bg/fg 正常恢复退出；kill tty(137)→ sysmgr 自动重启 → login 回归；ptytest 17/17 全 PASS 无回归。

## 2026-09-14 tty/pty P3：崩溃恢复验证通过 + sh kill 内建修复

- sh builtin kill 参数顺序修复（command.rs）：此前实现为 kill <pid> [sig]，把 POSIX 的 kill -9 <pid> 解析成 kill(-1, SIGTRAP) 组广播，导致"kill tty 后系统风暴"的假象；现支持 kill -SIG <pid>（数字/信号名）与 kill <pid> [sig] 两种形式。
- 串口直验：kill -9 tty → sysmgr 检测 tty exited code=137 restart=yes → 自动重启 tty（pty 槽位 0 重建）→ login 重拉 → T+2.0s 恢复 FormaOS login: → 重新登录正常（新 tty/sh 会话）。
- ptytest 17/17 全 PASS：多 pty 分配/读写独立、close master→slave EOF、16 槽位查询、槽位回收复用、路径穿越/越界 N/pts/99 拒绝不 panic、池满 ENOSPC。

## 2026-09-14 tty/pty P5：tty 纳入 devmgr + VFS 彻底去 /dev + pty 动态分配

- 内核 src/subsystem/ipc/pty.rs：固定 [PtyEntry; 16] 改为 SpinLock<Vec<PtyEntry>>（PTY_INIT_CAP=16 仅初始容量）；拆分 init_slot；console 强制槽 0（空表先 push EMPTY）；普通分配复用空闲槽或 try_reserve+push 动态扩容；pty_slave_open 返回 Result（新增 PtyError::Locked）。
- 内核 VFS 去 /dev：fs_driver.rs 删除 FsBackend::Dev 与 /dev 前缀分支；service_fs.rs 删除 SVC_DEV（通道数组 2：SVC_SYS=0/SVC_CTL=1）。
- 内核 sys_fs.rs：sys_open 删除 /dev/pts/N 分支；新增 SYS_PTY_OPEN_SLAVE(372)（Locked→EACCES、越界/空槽→ENOENT、fd 耗尽→EMFILE；fd 挂 CapObject::PtySlave）；syscall dispatch 372。
- 内核 src/modules/driver/mod.rs：DeviceClass::Terminal=7（devmgr class_name 同步 "terminal"）。
- devmgr：删除 io_serve/io_rsp/find_device/devmgr-io/svc_register 等 devfs 残留（设备层只管设备身份/注册/心跳/热插拔事件）；svc_query 走 SVC_SYS 通道。
- sysmgr：ctl 通道注册 SVC_CTL、io 走 SVC_SYS；服务表：devmgr→keybdmgr→tty→login（tty 先行，login 重试等待）。
- tty 进程：先 forma_pty_alloc(console 槽 0) → TIOCSPTLCK 解锁 → forma_driver_register("tty", Terminal=7) → setuid/gid 降权 → 心跳循环（forma_driver_heartbeat）。
- login：open /dev/pts/N 失败后 100x50ms 重试（吸收 tty 解锁竞态，等价 POSIX getty 等待设备）。
- POSIX 兼容层（userspace/libc 与 forma-rust-std/forma-libc 双份一致）：open/openat 拦截 /dev/pts/N → parse_pts_path → SYS_forma_pty_open_slave=372（AT_FDCWD 的 openat 同样翻译）；新增 forma_driver_register(352)/forma_driver_heartbeat(353)/forma_driver_set_state(357) 封装。
- 串口直验（tcp 4582）：登录 root/root → shell 正常；ptystress 全 PASS（/dev/pts/1 动态分配、locked EACCES、unlock、双向往返、close master→EOF、fork 唤醒、16KB 压力、churn 100 轮、console 槽 0 防呆 EBUSY）；kill tty(143) → sysmgr restart=yes 重启 tty pid=11 重新注册 slot=5 → login 重拉。
- 注：QEMU tcp 串口的历史缓冲在未连接期间被丢弃，读取需在启动后立即连接（file: 后端不受影响）；本条目含 P4（看门狗扩展 30 分钟 0 kill 0 泄漏）验证通过。

## 2026-09-14 — P6-1a/1c/4 时钟中断与安全加固（第一轮落地）

### P6-1a TSC 时钟 + BSP/AP 统一 tickless（已验证）
- `driver/time.rs`：新增 `rdtsc()`、`calibrate_tsc()`（忙等 PIT 校准，频率越界回退 1GHz）、
  `now_ns()`（纯 64 位换算，避免 `__udivti3` 链接错误）、`tsc_freq_hz()`、`ns_since_boot_start()`。
- `core/timer.rs`：hrtimer 堆改为纳秒语义，新增 `peek_next()` 读堆顶最早 deadline。
- `core/arch/apic.rs`：新增 `init_bsp_timer()`（÷16 分频校准 → one-shot → idle 兜底）、
  `ns_to_count()`；校准失败走 `err::degrade(ClkApicTimer,…)`。
- `core/scheduler/sched.rs`：`tick()`（PIT IRQ0）瘦身为墙钟/统计/watchdog/klog；
  `tick_ap()` 重写为 BSP/AP 统一入口（vector 40）：now_ns → 弹出到期 hrtimer → 唤醒睡眠
  线程（last_cpu 亲和入队 + 跨核 IPI）→ 时间片 → 均衡 → `arm_next()`（取 hrtimer 堆顶与
  本核 slice 截止较近者，clamp [1, IDLE_NS]）。
- deadline 调用方全量迁 ns：sys_time/sys_poll/service_fs/oom/process_types。
- 串口直验：登录、schedstress 48 线程、shmstress、swapstress（8192 页写 + swapout + verify）、
  sleep 全过。

### 修复：LAPIC MMIO #PF（已验证）
- 根因：LAPIC 0xFEE00000 位于 3-4GiB MMIO 窗口，`create_user_pd()` 只给用户 PML4 建了
  PML4[0]→PDPT[0]，缺 PDPT[3]→MMIO_PD，内核中断在用户 CR3 下写 LAPIC 即缺页。
- 修复：`vmm_user::create_user_pd` 在 `*pdpt.add(3)=MMIO_PD|W|P`（无 USER 位）；
  `vmm_cow::clone_subtree` 对 level4 index256 与 level3 index3 直接共享（不克隆，
  否则会把 LAPIC PTE 递归克隆成 PTE_USER 并误计 refcount）。

### P6-1c I/O APIC 接管外设中断（已验证）
- `core/arch/ioapic.rs`（新建）：MMIO 0xFEC00000 间接寻址；IOREDTBL 读写；
  `route(gsi,vec,level,active_high)` 固定投递 BSP LAPIC；`init()` 全 mask →
  路由 IRQ1→33、IRQ4→36、IRQ9/10/11→41/42/43（按 MADT override 极性/触发）→ 8259 全屏蔽。
- `acpi.rs`：MADT type1（I/O APIC）+ type2（IRQ source override）解析；修复 type2 irq
  字节偏移（+2→+3，此前 bus 字段被当 irq 打印成 IRQ0）。
- `vmm_kernel.rs`：MMIO_PD[0x1F6]=0xFEC00000（IOAPIC）+ [0x1F7]=0xFEE00000（LAPIC）。
- `idt_entry.rs`：IRQ33/36/41-43 补 LAPIC EOI。
- 串口直验：登录/schedstress 经 IOAPIC 路由正常；启动日志确认
  `[ACPI] MADT: … I/O APIC @ 0xfec00000` 与 `[IOAPIC] base=0xfec00000 ver=0x170020 max_gsi=23`、
  5 条 IRQ source override 正确（IRQ0→GSI2、IRQ5→GSI5、IRQ9/10/11→GSI9/10/11 flags=0xd）。

### P6-4 安全：NX/SMEP/SMAP 检测与错误模块化（已验证）
- `vmm.rs`：新增 `cpu_has_smap()`（CPUID.07H:EBX[20]）、`cpu_has_nx()`
  （CPUID.80000001H:EDX[20]）、`enable_nxe()`（EFER.NXE，不支持走
  `err::degrade(SecNxUnavail)`）、`detect_smap()`（能力检测+决策：copy 路径未全量审计前
  不启用，报 INFO；CPU 不支持走 `err::degrade(SecSmapUnavail)`）。
- `enable_smep()` CPU 不支持路径改走 `err::degrade(SecSmepUnavail)`。
- `main.rs` 启动序列：enable_smep → enable_nxe → detect_smap。
- 成功路径静默（LOG_INFO 不刷串口），失败/降级显式 `[err:…]`；登录验证通过。

## 2026-09-14 — P6 SMP 亲和 + hrtimer 接口（②/①-1b 落地）

### ② CPU 亲和（SMP 真正调度）
- `Thread.affinity: u64`（0=不限，clone 继承父亲和）
- 调度器：rq_enqueue_balance 仅扫亲和内核、wake_thread 唤醒亲和化、next_runnable 跨核迁移（保留 prio+boost）
- syscall 378 sched_setaffinity / 379 sched_getaffinity（pid=0 当前进程；空掩码 EINVAL；mask 0 对用户呈现全在线核）
- 用户态回归 afftest（裸 syscall）：默认全核 / set→get 一致 / 恢复 / EINVAL / 亲和下 4 线程 join —— 全 PASS；schedstress 48 线程全 join OK

### ①-1b hrtimer 用户态接口
- 内核 sys_clock_nanosleep（自定义号 380）：CLOCK_MONOTONIC，flags=0 相对 / 1 TIMER_ABSTIME（deadline 直接取单调纳秒，与 clock_gettime 同源 TSC）；公共 sleep_until_deadline 路径复用定时器堆
- libc：clock_nanosleep(1, TIMER_ABSTIME, …) 走 380，其余时钟 ENOTSUP；相对模式仍走 nanosleep
- 用户态回归 hrtest：rel 300ms≈307ms、abs 200ms drift=2ms、非法 flags→EINVAL —— 全 PASS

### 验证环境
- -smp 2 QEMU 串口直验：登录 → afftest / hrtest / stdthread（thread result 84）/ schedstress 全部通过
