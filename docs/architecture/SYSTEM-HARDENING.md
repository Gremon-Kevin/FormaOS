# FormaOS 基础设施硬化（dmesg · watchdog · 定时器堆 · OOM 监测 · SMEP）

对应 P3.5（新一批 patch）。目标：把内核从「能跑」推进到「可观测、可自检、
有底线安全」，全部为单核下可验证的基础设施改动。

## 1. dmesg 环形日志缓冲（`src/core/dmesg.rs`）

- 256 条固定容量环形缓冲（每条 ≤192B），无堆分配，启动早期即可用。
- 级别与 Linux printk 对齐（EMERG/ALERT/ERR/WARN/NOTICE/INFO/DEBUG）。
- `serial_line` 自动镜像进 ring（INFO），串口直出不变——**所有现有诊断
  自动可回读**。
- 并发：单核「关中断」原子写（cli + 恢复原 IF），中断上下文嵌套安全，
  不引入锁序（日志是叶子资源，任何持锁路径可写）。
- 用户态读取：`syslog(103)`（type=3 读全部，一次性快照）。
- SMP 阶段 4：改 per-CPU buffer 或 irq-safe 锁。

## 2. 调度器 watchdog（`kernel/src/sched/sched.rs`）

- 每次 tick 检查与上次 tick 的间隔（gap）。gap > 50ms 记一次 strike，
  连续 3 次 panic（"soft lockup"）。
- 能抓到的故障：内核路径关中断过久、tick 处理被饿死、隐蔽自旋。
- 诚实边界：中断被关时 tick 根本不进来，此类死锁需 NMI watchdog
  （本地 APIC + NMI），属阶段 4（SMP/tickless）前置项。

## 3. 定时器堆（`src/core/timer.rs`）+ nanosleep 重写（`sys_time.rs`）

- 二叉最小堆（按 deadline ticks 升序），`add` / `pop_due` O(log n)、无分配。
- `tick()` 不再 O(N) 全表扫描：只 pop 到期项唤醒对应线程。
- `sys_nanosleep` 从「置 Blocked 后 spin_loop 忙等烧核」改为「定时器堆注册 +
  schedule() 让出 CPU」，到期由 tick 唤醒。锁序：进程表(2) → timer(3) 合法。
- 精度：当前仍是 PIT 10ms tick 粒度；**纳秒级 hrtimer** 需要 TSC 校准 +
  APIC one-shot（tickless），属阶段 4。

## 4. OOM 监测（`src/core/oom.rs`）

- 物理帧分配失败自动登记：计数 + 最近失败 tick + dmesg（ERR）。
- `pressure_level()`：按剩余可用帧给 0 正常 / 1 低 / 2 危急。
- 诚实边界：**不主动杀进程**——安全 kill 需退出/信号路径专用 pass
  （不能在 PMM 锁内或中断上下文做）；**无 swap 时匿名页 LRU 回收无后备
  存储**，回收与 OOM killer 依赖阶段 4 内存子系统扩展。

## 5. SMEP（`kernel/src/mm/vmm.rs`）

- 启动时 `enable_smep()`：CPUID 检测支持后置 CR4.SMEP（bit20）。
  内核执行用户页 → page fault，关闭用户态 ROP/JOP 跳内核执行面。
- **SMAP 已启用**（V9/P-4）：`vmm::detect_smap` 在 BSP 置 CR4.SMAP，AP 在
  `ap_main` 各自 `enable_smap_this_cpu`；用户内存访问统一经 `phys_win` 高端别名，
  supervisor 直接解引用用户 VA 会被硬件挡住（CPU 不支持时显式 `SEC_SMAP_UNAVAIL`）。

## 推迟项（不是遗漏，是工程取舍）

| 项 | 为什么推迟 | 前置 |
|---|---|---|
| ~~SMAP（CR4.SMAP）~~ | 已完成（V9）；用户访问统一走 `phys_win`，无需 stac/clac | — |
| 纳秒级 hrtimer | PIT 100Hz 只到 10ms；需要 TSC 校准 + 可编程时钟 | 阶段 4（tickless） |
| swap / 匿名页 LRU 回收 | 无后备存储则回收即丢数据 | 块设备/文件映射子系统 |
| 主动 OOM killer | 不能在锁内/中断上下文杀进程 | 退出路径专用 pass |
| NMI watchdog | 软锁检测的补强，需本地 APIC + NMI | 阶段 4（SMP） |

## 验证方式

- 构建：`node build.js build-no-uutils`（本批 patch 已通过完整构建）。
- 运行时（QEMU 串口）：boot 日志出现 `[BOOT] ... per-CPU`（SMEP 启用后
  追加 `smep: CR4.SMEP enabled`）；用户态 `syslog(3)` 可读回内核日志；
  长时间 `sleep` 不再占满 CPU。
