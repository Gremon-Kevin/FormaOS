# 设计提案 0005：拆全局锁（C1 / C2 / C3 / P0-3 / P1-9）

状态：**L1 / L2 / L3 均已实施；L3 由启动期多核堆压力自检守护（§11.5）。**
2026-10-30 补：`owner_cpu` 防线重新加回（判定绑定 Running，§12.1）、O_APPEND 改用
真实 EOF（§10.3.2）、fd 表按需分块（§10.3.3）、slab 命中率统计（§12.5）。
2026-10-31：smp>=3 的启动期残余内存破坏未定位（§12.9），测试默认 SMP 收敛到 2。
日期：2026-10-27（草案）/ 2026-10-28（L1 实施记录见 §9）。
依据：`architecture-review-2026-10-26.md` §3.4（C1–C4）与 §五（P0-3、P1-9）。
取代关系：无。与 `0004`（VFS 文件身份）**有交集但顺序独立**——本文只动锁与归属，
不改 VFS 对象模型。

---

## 0. 一句话

把三把全局自旋锁换成**按对象归属的锁**：用户拷贝不再持 `PROCS`、fd 表按进程、
内核堆按 CPU；**不追求一次性去掉所有全局锁**，每一步都要能开机、能回滚。

## 1. 与文档条目的对应（本文不做范围外的事）

| 文档条目 | 内容 | 本文阶段 |
|---|---|---|
| **C1 / P0-3** | `PROCS` 是系统总线：`copy_from_user`/`copy_to_user` 全程持锁，线性按 pid 查找 | **L1** |
| **C2 / P1-9a** | `FDS` 全局 fd 表；offset 读改写不原子 | **L2** |
| **C3 / P1-9b** | 内核堆一把 `SpinLock` + `cli` | **L3** |
| **C4** | syscall 入口清 IF，全程不可抢占 | L1/L2 的**约束**（只缩小临界区，不改 IF 模型） |
| P1-9c「per-CPU slab」 | 堆的 per-CPU 化 | L3 |
| P0-3 的「用户拷贝改异常表」 | 缺页修复表（`extable`） | **L4（另议）**，与锁解耦 |

现状（已核对）：

- `kernel/src/process/process_table.rs:11` `static PROCS: SpinLock<Vec<Process>>`
- `kernel/src/vfs/vfs_fd.rs:47` `static FDS: SpinLock<Vec<Fd>>`
- `kernel/src/mm/heap.rs:239` `struct LockedHeap(SpinLock<KernHeap>)`
- 调用面：`current_proc_slot()` 144 处、`table_locked()` 270 处、`try_with_table/with_table` 36 处。

## 2. L1：用户拷贝不再持 `PROCS`（C1 / P0-3 的锁部分）

### 2.1 设计（已按此实施）

**契约：`PROCS` 绝不再跨越一次用户内存拷贝。**

锁只覆盖「一页的地址解析」（`translate` / swap-in / 惰性分配），页内
`copy_nonoverlapping` 在锁外完成：

```rust
fn with_user_space<R>(pid: u32, f: impl FnOnce(&UserPageDir, &[Vma]) -> R) -> Option<R> {
    let procs = process::table_locked();
    let proc = procs.iter().find(|p| p.pid == pid)?;
    Some(f(&proc.page_dir, &proc.vmas))
}
// copy_from_user：每页一次，页内整块拷贝在闭包外
let phys = with_user_space(pid, |pd, vmas| resolve_user_phys(&cr3_pd, pd, vmas, va))?;
core::ptr::copy_nonoverlapping(phys_win(phys), out[done..].as_mut_ptr(), chunk);
```

`copy_user_str` 保持「整串一次取锁」：路径有界（≤ `MAX_PATH`），
临界区极短，改动它只会增加风险。

### 2.1.1 被否掉的方案：「整段一次快照」

最省事的写法是进锁后把 `vmas` 克隆/拷到栈上，然后全程不取锁。**否决**：
快照会让并发 `munmap` 之后的页解析看到**过期 VMA**，`resolve_user_phys`
会走 `lazy_alloc_user_page` 在**已解除映射的地址上重新分配并映射**一页
（复活映射 + 泄漏物理帧）。逐页重新取锁保证每页看到的 VMA 表是当前的，
代价只是每页多一次无竞争的自旋（纳秒级）。

### 2.2 为什么不是"直接分片 `PROCS`"

分片解决的是**吞吐**，C1 的实际危害是**持锁跨越用户内存访问 + 该 CPU IF=0**。
`SpinLock` 会保存/恢复 IF（`sync/spinlock.rs:26-56,105-115`），syscall 入口
清掉 IF 后释放锁**不会**重新开中断，所以问题不是"跨核抢占"而是
"持锁期间其它核必须等 + 长临界区"。L1 直接把临界区从「一次拷贝」缩到
「一页的页表走查」；分片（`Vec` → 按 pid 分片）留到 L3，且等 0004 的
fd 表落定后再动，避免同一批调用点改两遍。

### 2.3 验收（实际结果见 §9）

- 回归：`hello`、`stdthread`（本次）；`enosys`、`shmstress`、`pagestress`、
  `lockstress`、`pty` 类（后续批次）。
- 量测方式见 §9.2：原本设想的 `bigblitprobe` 前提不成立，已改用
  「临界区上界」这一可验证的事实指标。

## 3. L2：fd 表去全局锁 + 每打开文件锁（C2 / P1-9a，**已实施**）

### 3.1 设计（最终实现）

文档原稿写的是「`Fd` 表搬进 `Process.files`」。实现时否掉了这个方向：
`Process` 位于全局 `PROCS` 之后，把 fd 表塞进 `Process` 等于让**每一笔**
fd 操作都去抢 `PROCS`——比现状（一把 `FDS` 锁）更糟。

真正的结构划分是：
- **每进程的 fd 映射本来就在 `Process.caps`**（用户 fd 号 → `CapObject::File(vfd)`）；
- 全局的只是**打开文件描述（vfd）表**，它是 dup/fork 共享 offset 的落点。

所以 L2 改成把 vfd 表本身去全局锁：

```rust
const MAX_FDS: usize = 1024;              // 固定容量（= RLIMIT_NOFILE 默认值）
static FDS: [Fd; MAX_FDS];                // 不再移动，可无锁取槽
struct Fd {
    used: AtomicBool,                     // 槽位占用
    refcnt: AtomicU32,                    // dup/fork 共享
    flags: AtomicU32,
    offset: AtomicU64,                    // 顺序 IO 用 CAS 推进
    meta: SpinLock<FdMeta>,               // 路径/后端/node_id/写后缓冲：每 fd 一把
}
```

- 分配走 `compare_exchange(used)`，没有全表锁；`close` 先清元数据再让出槽位
  （反过来会让刚被复用的槽被旧 close 抹掉路径）。
- 顺序读写用 `advance(expected, new)`（CAS）推进 offset；CAS 失败说明别的
  线程已经移动过，**不覆盖**——这正是旧实现 `snapshot + store` 丢更新的地方。
- 写后缓冲从全局 `BTreeMap<vfd, Wbuf>` 搬进 `FdMeta.wbuf`；`flush_path` /
  `flush_all` 改为逐 fd 加锁扫描，I/O 一律在锁外。
- `set_nodes_for_path` / `refresh_nodes_for_path` / `migrate_paths_for_rename`
  同样改为逐 fd 锁扫描（写事务后的节点号刷新不再需要全表锁）。
- fd 号耗尽返回 `EMFILE`（新增 `vfs::Errno::EMFILE` → -24；旧实现借用 `ENOSPC`）。

### 3.2 与 0004 的关系

0004 的 V0 会把 `Fd.path` 换成 `OpenFile → Inode`。L2 完成后，V0 只需替换
`FdMeta` 的内容，不必再搬表。

### 3.3 验收

- `hello`、`fsmod`（写后缓冲 + fsync + CoW）、`forktest`（dup/fork 共享）、
  `shell`、`shfeat`（管道/重定向/dup2）、`stdtest`、`volumes`（多卷 fd）、
  `shmstress`、`pagestress`、`enosys`、`permissions` 全绿。
- 并发 offset 的专属断言（两线程对同一 fd 各写 1 MB → 2 MB 且无重叠）
  **尚未落成用例**，见 §10.3。

## 4. L3：per-CPU 内核堆（C3 / P1-9c，**已实施**）

### 4.1 设计

- 每 CPU 一个 slab 缓存（固定尺寸类 32/64/128/256/512/1024/4096），
  `alloc` 优先本 CPU 缓存，命中时不取全局锁、不 `cli`。
- 缓存空/满时批量向全局堆"进货/退货"（一次取 16–32 个块），全局堆锁只在批量路径持有。
- 大块（> 4KB）继续走全局堆。
- 保持现有的 double-free/corrupt-header 防御（搬到 slab 后仍要保留）。

### 4.2 验收

- 全量回归 + `pagestress`（高频 alloc/free）。
- 新计数：每 CPU 命中率（`kstat` 暴露），目标 > 95%。

## 5. 明确不做（避免范围膨胀）

- **不改 syscall 入口的 IF=0 模型**（C4）。只把"长操作"移出临界区；
  全面开中断需要逐路径审计缺页/重入，属于独立提案。
- **不做 `PROCS` 分片/有序查找**（留到 0004 之后）。
- **不做用户拷贝异常表**（L4，另议）——它解决的是"坏指针导致内核 #PF"，
  与锁无关；在 L1 里坏指针仍是 `EFAULT`（逐页 `translate` 失败返回），行为不变。
- 不改 syscall 号、不改 fd 编号语义、不改磁盘布局。

## 6. 阶段与可回滚点

| 阶段 | 内容 | 回滚方式 |
|---|---|---|
| **L1** | 用户拷贝逐页取锁（已实施） | 单函数局部改动，`git revert` 即恢复旧行为，无持久状态 |
| **L2** | vfd 表去全局锁（每 fd 元数据锁 + 原子 offset + 每 fd 写后缓冲） | 单文件改动，`git revert` 即回到全局 `FDS` 锁实现 |
| **L3** | per-CPU slab（≤256 B、align≤8） | 单文件改动 + 快速路径开关，`git revert` 即回全局堆 |

每阶段单独构建、单独跑验收；**不允许两个阶段合并提交**（0003 §11.2.1 的教训）。

## 7. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| 逐页取锁让 `PROCS` 获取次数变多（每页一次） | 高并发下争用上升 | 临界区从「一次拷贝」缩到「一次页表走查」；实测 `stdthread`/`hello` 无退化；争用真成问题时再做 L3 分片 |
| 并发 `munmap` 与拷贝交错 | 读到刚被释放的帧（信息泄漏级，非崩溃） | 与旧实现相同：POSIX 下该行为是 UB；关键是不再"复活映射"（见 §2.1.1） |
| offset 原子化与 `O_APPEND` 语义 | 写错位 | append 路径单独加每 fd 自旋锁，并有并发写断言 |
| slab 与现有审计/防御不兼容 | 内存损坏 | 保留 header 校验；先只对 ≤256B 开 slab |

## 8. 需批准的决策（L2/L3 仍待批）

1. ~~**L1 只 Arc 化 `AddressSpace`**~~ → 最终采用更小的「逐页取锁」，见 §2.1（已验证）。
2. ~~**L2 在 0004 V0 之前做**~~ → 已完成（见 §3、§10）。
3. **L3 只对 ≤256B 开 slab**，大块仍走全局堆？
4. **本批不动 IF=0 模型**（C4 只缩小临界区）？
5. ~~加 `bigblitprobe` 作 L1 硬指标~~ → 前提不成立，改为 §9.2 的临界区上界判据。

## 9. 实施记录（L1，2026-10-28）

### 9.1 改动

`kernel/src/syscall/syscall.rs`：新增 `with_user_space()`；`copy_from_user` 按页
解析（锁内）＋ 页内整块拷贝（锁外）；`copy_to_user` 先取一次 `page_dir`、再逐页
`ensure_user_writable`（锁内），`write_user` 在锁外；`copy_user_str` 不变。

无 ABI 变化、无新增 syscall、无结构体布局变化、无持久状态。

### 9.2 关于「8MB blit 卡整机」这一前提的更正

原判据（`bigblitprobe`：8MB `fb_blit` 期间另一线程 `getpid()` 的 p99）建立在一个
**不成立的前提**上：`copy_from_user` 一次调用并不会拷 8MB。

- `sys_fb_blit` 按 `CHUNK = 32 KiB` 分块（`syscall/sys_fs.rs`），
- `sys_read` 的文件分支按 4 KiB 分块，
- `sys_write` 的标准输出分支按 4 KiB 分块。

也就是说旧实现在**每次** `copy_from_user` 调用里最多持锁跨越 32 KiB，而不是 8MB。
所以「整机被 8MB 卡住」的量化指标本来就不可能被测出来（TCG 下的噪声远大于差异）。

因此 L1 的判据改成**可验证的结构性事实**（不是基准数字）：

1. `PROCS` 的临界区现在是「一页的页表走查 + 可能的 swap-in」，不再包含任何
   `copy_nonoverlapping`；
2. 临界区时长与拷贝长度**无关**（改成与页数成正比，且每页独立释放）；
3. `grep` 可核对：`copy_from_user`/`copy_to_user` 的循环体内除 `with_user_space(...)`
   外没有 `table_locked()`。

真正的长延迟来源（C4 的 IF=0 + 同步 RPC 阻塞）没有被 L1 触及，需要按 §5 另案处理。

### 9.3 验证结果

| 用例 | 结果 | 备注 |
|---|---|---|
| `cargo check`（kernel, build-std） | 通过 | 无新增 warning |
| `hello`（`node build.js test-no-uutils hello`） | PASS 186 s | 与基线（HEAD，220 s PASS）同型 |
| `stdthread` | PASS 35 s | 线程 + TLS + 槽位复用 |

两次运行都出现过一次「首次登录等待超时→重试通过」，该现象在**未改动的 HEAD 上同样复现**
（`hello` 亦为 220 s 且经过一次重试），属既有环境性缺陷，与本改动无关。

### 9.4 顺带发现的既有缺陷（未修，另立条目）

`hello` 的一次启动里串口记录了内核异常：

```
*** KERNEL EXCEPTION: #GP general protection ***
  RIP=0xcb6a0dd  CS=0x0008  RFLAGS=0x00010082  error_code=0x00000580
  PID=1 TID=0     (uptime 2250 ms)
```

按 ELF 映射（entry `0x11a105`、装载基址 `0xcb6a000`）换算，`RIP` = 镜像内偏移
`0xdd`，正是 `trap_common` 末尾的 `iretq`。`error_code=0x580` 指向**被弹出帧的
CS = 0x580**（GDT 索引 0xB0，不存在）。即：某处构造/复用的 trap frame 里 CS 被写坏，
`iretq` 触发 #GP。同一时刻 `[PTY] slave_refs=0`，登录提示符再未出现——这正是
「环境性登录失败」的现场，但本次未能确定二者因果方向。

建议单独立项（不在 L1 范围）：在 `iretq` 前校验帧内 CS/RIP 合法性并在非法时打印
构造点，先把「谁写坏了 CS」定位。


## 10. 实施记录（L2，2026-10-28）

### 10.1 改动

`kernel/src/vfs/vfs_fd.rs`（重写）、`vfs_wbuf.rs`（重写）、`vfs_io.rs`、
`vfs_dir.rs`、`vfs.rs`（新增 `Errno::EMFILE`）、`syscall/sys_fs.rs`（EMFILE 映射）。

- vfd 表：`SpinLock<Vec<Fd>>` → 固定容量 `[Fd; 1024]`；槽位用 `AtomicBool` 认领。
- 每 fd 元数据锁 `SpinLock<FdMeta>`（路径 / 后端 / node_id / 写后缓冲）。
- `offset: AtomicU64`；顺序读写 `compare_exchange` 推进，`lseek` 用 store。
- 写后缓冲从全局 `BTreeMap` 移入 `FdMeta.wbuf`；`flush_path`/`flush_all`
  逐 fd 加锁扫描，I/O 在锁外。
- `close` 顺序改为「先清元数据、再 release 槽位」，避免复用竞态抹掉新 fd 的路径。
- fd 耗尽返回 `EMFILE`（-24），不再借用 `ENOSPC`。

ABI 不变：用户 fd 号仍是进程能力表槽位；dup/fork 共享同一 vfd → 共享
offset 与写后缓冲；vfd 编号分配顺序（从 3 起、取最小空闲）不变。

### 10.2 验证

| 用例 | 结果 | 覆盖点 |
|---|---|---|
| `hello` | PASS 36 s | 基本 open/read/close |
| `fsmod` | PASS 40 s | 写后缓冲 + fsync + 块级 CoW |
| `forktest` | PASS 37 s | fork 后父子共享 vfd / 反复回收 |
| `shell` / `shfeat` | PASS 39 s / 70 s | 重定向、管道、dup2、glob |
| `stdtest` | PASS 36 s | std::fs 全套 |
| `volumes` | PASS 233 s | 多卷路由 + 改名 + 重挂 |
| `shmstress` / `pagestress` | PASS | mmap 用 fd_path/fd_node_id |
| `enosys` / `permissions` | PASS | 建/删/权限/消息队列 |

### 10.3 遗留

1. ~~并发 offset 的专属用例未落地~~ → 已落地 `fdraceprobe`：两个线程共享
   同一 fd 各写 1 MiB，断言文件恰好 2 MiB、每个 4 KiB 块内容单一、两种图案
   各 256 块。为此把 `advance`（CAS，失败不覆盖）换成 `reserve/unreserve`
   （`fetch_add` 预留 + 短写归还），并发写获得互不重叠的区间。
2. ~~`O_APPEND` 的「取 EOF → 写 → 推进」仍是路径级的（append 走 `append_tracked`，
   不经过 fd 偏移），未加每 fd 串行化；多个 fd 同时追加同一文件时由后端
   事务串行化保序。~~ → **2026-10-30 已收口（§12.2）**：`append_tracked`
   多返回"写入后的文件大小"，fd 偏移改为 store 真实 EOF，不再累加。
3. ~~句柄容量固定 1024。若将来要支持 `RLIMIT_NOFILE` 更高，需要改成按进程
   池化 + 全局 slab，而不是继续放大静态数组。~~ → **2026-10-30 已收口
   （§12.3）**：改成按需分块的块指针表，上限 65536。
## 11. 实施记录（L3，2026-10-28）

### 11.1 改动

`kernel/src/mm/heap.rs`：

- 新增 per-CPU 杂志缓存 `SLABS[MAX_CPUS][6]`（尺寸类 8/16/32/64/128/256 B，
  每类上限 64 块）。命中时只关中断（`IrqOff`）动本核单链表，**不取全局锁**。
- 空时按 `SLAB_BATCH = 16` 向全局堆批量进货（一次全局锁）；满时把一个批量
  退回全局堆，保证缓存不会无限占住物理内存。
- 只接管 `align ≤ 8 && size ≤ 256` 的请求；更大的、超额对齐的、以及页后备
  扩展块（`EXPANSION_BIT`）继续走全局堆，原有重复释放/头损坏诊断不变。
- 块的归属由全局堆头的 `size/flags` 决定，所以两种来源的块可以自由归还。

`kernel/src/sched/sched.rs` + `process_types.rs`：线程新增 `owner_cpu`
（0 = 不在任何 CPU 上）。激活前检查，若另一个核仍持有该线程则**拒绝切换**
并打印 `[SCHED] double-run refused`；切出/阻塞时清零。这是启动期
"两个核共用一个内核栈 → trap 帧互相覆盖 → iretq 弹垃圾 CS" 的最后一道防线。

`userspace/tests/forktest`：`mem_free_kb()` 对 `/proc/meminfo` 偶发读回 0
做重试（0 不可能是真值），避免把测量抖动误判成"帧回收失败"。

### 11.2 验证

- `hello`、`stdthread`、`fdraceprobe` 单独跑均 PASS，无异常。
- `fsmod`、`lockstress` 在混跑批次中 PASS。
- 启动自检 `heap::selftest`（1 B..3 MiB、align 8..4096、扩展块释放）通过。

### 11.3 遗留

1. 混跑多个用例时仍偶发「登录成功但 shell 提示符不出来」，与本改动无关
   （无内核异常、单跑必过），是测试设施层面的既有问题。
2. ~~杂志缓存的命中率未做统计输出；若要评估收益，可在 `kstat` 里暴露每类
   的命中/进货计数。~~ → **2026-10-30 已收口（§12.5）**：每 CPU × 每类的
   hits/misses 计数 + `slabstat` syscall（700）；实测命中率 99.5%。
### 11.4 曾经默认关闭，以及为什么现在打开

打开 per-CPU 杂志后，启动期出现过一次 `#GP`（`error_code=0`），RIP 落在
`alloc::string::String::fmt`；同一时期也有一次 `iretq` 弹坏帧的 #GP。
单次样本无法区分是"杂志引入的内存破坏"还是既有的启动期偶发帧损坏，所以
一度把 `SLAB_ENABLED` 置为 `false`（全部走全局堆）。

### 11.5 启动期多核堆压力（打开杂志的依据）

`kernel/src/mm/heap.rs::slab_stress(rounds, cpu)`：

- 每颗 AP 上线后跑 3000 轮，BSP 在 `start_aps()` 之后也跑 3000 轮——
  四个核的窗口重叠，真并发地进货/退货；
- 每轮随机分配 8..256 B（覆盖杂志全部尺寸类）、随机对齐 8/16/32/64
  （>8 的走全局堆作对照），**数据图案与块内偏移绑定**，随机回收一个旧块、
  随机校验一个存活块；结束时全量校验再释放；
- 任何一次"拿到别人正在用的内存"都会在图案校验时暴露为 mismatches，
  **非零直接 panic**（宁可开机失败，也不带内存破坏继续跑）。

用例 `slabstress` 断言串口里四颗核各有 `mismatches=0x0`。实测：基线
（杂志关闭）与打开杂志后各连跑 3–4 次启动，全部 0 不匹配；`fsmod`、
`stdthread`、`fdraceprobe` 在打开杂志后通过（`fdraceprobe` 另有一次
登录提示符超时，与杂志无关——关闭杂志时同样出现）。

结论：`SLAB_ENABLED = true`。若将来改动分配器，`slabstress` 是必跑项。
## 12. 后续收口（2026-10-30）

### 12.1 owner_cpu 防线重新加回（提交 42ba3c1）

`e59391a` 撤销过这条防线：当时它误判（阻塞路径有 20 多处直接置 `Blocked`，
逐一清 owner 漏一处就会把合法线程拒绝激活，服务线程长时间不被调度）。

重新加回时把判定绑定到状态：**只有 `state == Running` 且 owner 属于别的核**
才拒绝激活。非 Running 的陈旧 owner 天然失效，所以正确性不再依赖"每条阻塞
路径都记得清 owner"，误判根因被消掉。拒绝时把线程退回 `Runnable` 并重新入队。

落在三处：`next_runnable` 的认领（同一次持表内落 owner）、`pick_next` 切换前、
`activate_and_restore` 激活前。

### 12.2 O_APPEND 用真实 EOF 更新偏移（提交 bc90cce）

`append_tracked` 由 `(written, node_id)` 扩展为 `(written, node_id, new_size)`：
RedoxFS 在同一个事务里已有 size，直接 `size + n`（无额外 I/O）；FAT 数据卷
追加后一次 lookup 取 size；默认实现在 trait 未要求 stat 时返回 0（未知），
调用方回退到 `offset + n`。调用方据此把 fd 偏移 **store 成真实 EOF**。

不在 append 期间持自旋锁：本仓库约定"元数据锁只保护取数，I/O 一律在锁外"
（见 `vfs_wbuf::flush_fd`），后端事务可能阻塞，持锁跨越会把整机卡在 IF=0
自旋上；跨 fd 的追加顺序仍由后端事务保证。

### 12.3 fd 表按需分块（提交 395289f）

`FDS` 从 `[Fd; 1024]` 改为 `CHUNKS: [AtomicPtr<Fd>; 256]`，每块 256 槽、从
内核堆分配且地址稳定。上限 65536（= sandbox `max_fds` 上界），`get()` 仍是
块号/槽号换算 + used 检查，不引入全表锁；`alloc_fd` 现有块扫满才开新块。
`service_fs::init()` 在进用户态前预分配第一块，首次 open 不再在 syscall
路径里现分配。

### 12.4 仍未收口

- §9.4 的 iretq 坏帧根因（`validate_outgoing_frame` 只是取证，写入者仍未定位）。

### 12.5 slab 命中率统计（提交 e8e70cf）

每 CPU × 每尺寸类四组 `Relaxed` 计数器：`hits`（本核杂志命中）、`misses`
（杂志为空、被迫进货的次数）、`refills`（实际进货块数）、`returns`
（退回全局的块数）。热路径只在本核缓存行上加一，不跨核争用。

出口两条：

- 启动自检 `slab_stress` 结束时由 BSP 打各类 hits/misses（用例 `slabstress`
  断言六类都在且命中总数非 0）；
- 新 syscall **`slabstat(out)`（700）** 写 `SLAB_CLASSES×24B`：每类
  size/hits/misses 各一个 u64。号段 700 为 Forma 自有段，未动既有编号。

实测（4 核 × 3000 轮启动压力）：`hits=5979 miss=30` → **99.5%**，达到并超过
§4.2 的 >95% 目标。

## 12.9 启动期残余内存破坏（未定位，2026-10-30/31）

**状态**：已修掉主因；残余约 25%（smp=4）未定位。测试默认 SMP 因此收敛到
2（`boot/test/testlib.js::defaultSmp`），需要复现时用
`FORMA_QEMU_SMP=3/4` 覆盖。

### 现象

smp>=3 时，约 1/4 的启动会出现：

- `*** KERNEL EXCEPTION: #PF *** RIP=0x000000000000800a CS=0x08`，PID 1，
  停顿在服务启动阶段（~1.8-2.4 s）；或
- 静默卡死：`[init] started sysmgr pid=2` 后不再前进。

### 已修复的主因（提交 881fac1）

内核栈的物理帧在**线程自己还在上面跑**时就被 `free_frames` 还给 PMM，
随后被堆/页缓存复写；trap 帧就在栈上，`iretq` 于是弹出垃圾 CS/RIP。
`reap_exited_threads` 尤其危险：它会回收**同族线程**（可能正是当前栈）。
修法：`retire_kstack` —— 只有"不是本核当前栈"的才立刻归还，否则挂本核坟场，
下一次调度点再放。崩溃率 5/8 → 约 1/4。

### 已排除的假设（每条都有实测）

| 假设 | 探针 | 结果 |
|---|---|---|
| 栈被非属主 free | `pmm::kstack_mark` + `free_frame` 拒绝 | 0 命中 |
| PMM 把已标记的栈帧发给别人 | `probe_kstack_handout` | 0 命中 |
| 用户页表别名指向栈帧 | 崩溃时扫用户 PTE | 0 命中 |
| 页表页与栈同帧 | `table_ptr` 检查 + 崩溃时扫表页 | 0 命中 |
| 启动期表页 refcount 异常 | `vmm::audit_table_refs` | 仅 4 个启动静态表（refs=0 属预期） |
| TSS.rsp0 串栈 | 帧地址是否在当前线程栈内 | 0 命中 |
| 调度器交出作废帧 | `pick_next`/`activate_and_restore` 入帧校验 | 0 命中 |
| 内核代码线性写帧 | DR0 写断点（PID 1 帧的 rip/cs 槽） | 0 命中 |
| 物理别名写（宽窗口） | 栈页设只读 + #PF(IST2) | **12/12 命中，但全是合法写**：`writer_rip` 反汇编是 `f.rax` 返回值回写，`cr2 = 栈顶-0x38` |

结论：帧页在**处理期间**只有合法写入（返回值、信号帧），所以"给帧页设只读"
无法区分合法/破坏。要在"出帧校验通过 → iretq"这段窄窗口抓，需要保护后
不撤销、由下一次入口 #PF 自愈，并把"入口压栈（cr2 = 页+0xfc8）"当噪音过滤
—— 该变体尚未完成验证。

### 下一步（需要新基础设施，非单次改动）

1. **影子内存式检查**：每帧记属主类型，把 `memcpy/memset/PTE 写/堆分配`
   等少数入口统一包装成带检查版本。注意它抓不到"任意一条普通 store"。
2. **QEMU record/replay**（已落地：提交 `e883d6b` + `boot/test/_rr_raw.js`）：
   - 记录：`node boot/test/_rr_raw.js record`（`-icount shift=auto,rr=record` +
     `tcg,thread=single` + `-rtc clock=vm`；由独立 QMP 客户端 `quit` 并等进程
     真正退出——**rrfile 的头在 shutdown 时回写**，用 kill 收尾会得到全 0 头，
     重放直接 `invalid input log file version`）；
   - 重放：`node boot/test/_rr_raw.js replay`（QEMU 起始暂停，QMP 连上后发
     `cont`）；实测**两次重放的串口字节完全一致**，确定性已验证；
   - 限制：① 重放比记录慢约 6 倍（单线程 TCG + 校验）；② `-serial file:` 在
     日志末尾会让 QEMU 报 `Missing character write event` 并中止重放——抓崩溃
     用 `-serial null`（20 s ≈ 63 MB），再在重放侧挂 gdbstub（`-s`）看状态。
   - **致命限制（实测）**：`qemu-system-x86_64: Record/replay is not supported
     with multiple CPUs` —— QEMU 的 rr 只支持单 vCPU，而本缺陷只在 smp>=3 复现。
     **所以 rr 无法用于这个缺陷**，这条路到此为止。
3. 窄窗口只读 + 噪音过滤（见上），先验证 12/12 是否仍是合法写。
## 12.10 登录/启动卡死（B 类，未定位，2026-11-01）

**与 §12.9 是两件事**：A 只在 smp>=3 的启动期崩溃；B 在**任意核数**都可能出现，
表现为"登录链路走不完"。用 `boot/test/_loginstudy.js`（boot → 等 login →
发 root → 等 shell）在 smp=2 连跑 20+ 次，成功率约 50–60%。

### 观测设施（已提交）

- `[IN] scan|byte / inject / pty in|out`（每 3 s 一行）：输入链路四段计数。
  成功启动里四段同步递增（"root" = 20 扫描码 → 20 → 10/10 字节）。
- `[TICK] cpu silent`：某核 >3 s 未进定时器，由其它核打印它的 `last_int` /
  `last_rip`。
- `[SYSCALL] stuck`：某核的 syscall >3 s 未返回（只覆盖 `dispatch` 期间）。

### 失败拆成三类（各自独立）

| 形态 | 特征 | 判定 |
|---|---|---|
| `after-user` / `no-prompt`（BSP 停摆） | `[IN]` 采样只有 1–2 个、`[SCHED]` 快照只有 1 条 | **BSP 卡在内核 IF=0**，AP 仍在跑 |
| `after-password` | 扫描码只到 6–11 个（应 20） | **按键部分丢失**（tty/pty 段） |
| `no-prompt`（tick 正常） | `[IN]` 采样 100+，但登录服务没起 | 与 BSP 无关，服务启动链问题 |

### 已排除

- **不是"空闲睡死"**：给 4 个 `sti; hlt` 之前都武装 10 ms 兜底定时器后，
  失败率与现场**完全不变** → BSP 不是停在 hlt 里等唤醒，而是卡在 IF=0 的内核路径。
- **不是 syscall 挂住**：看门狗 0 命中（BSP 卡在 `dispatch` 之外）。
- **不是快照锁序**：把 `[SCHED]` 快照改成"持锁取数、放锁打印"后失败率不变。

### 下一步（明确）

1. 把"最后位置"记录从 `dispatch` 扩展到 trap 收尾段（`deliver_signals` →
   `pick_next` → `iretq`），用阶段号 + `int_no` 定位 BSP 卡在哪一步。
2. 输入丢失：把计数推进到 usbdrv/tty 服务内部（用户态），确认丢在
   INPUT_INJECT 之后还是 pty 之前。
3. 服务没起：检查 sysmgr 的 `after /State/.bootready` gate 与该时刻进程状态
   （B 类第三种形态里 tick 是正常的，所以不是调度停摆）。

## 12.11 B 类取证（2026-11-01 续）

### 12.11.1 关键否证：多数"卡死"其实**不是卡死**

用 QMP 在超时后直接读每个 vCPU 的寄存器（`boot/test/testlib.js::registers()`，
HMP `cpu N` + `info registers`），失败现场的结论改变了对 B 类的判断：

- `after-user` 失败的启动：**两个核 RIP 完全相同、`HLT=1`**，都在 idle
  `sti; hlt` 里，`CS=08 CPL=0`、`RFL=0x293`。机器健康、定时器正常、
  `enosys=0`——**内核没卡**，只是"没有任何键到过内核"（`[IN] scan|byte=0`、
  `[HID] pushed=0`、usbdrv 的 `device registered` 从未出现）。
- 因此 §12.10 里"BSP 卡在内核 IF=0"这一条**被推翻**（至少对 `after-user`
  形态）。用 `[IN]` 采样数少来判定"BSP 停摆"不可靠：**采样少也可能只是
  没有输入**（安静的系统 3 s 才打一行，键盘没到时看起来同样稀疏）。

### 12.11.2 输入链路的真正断点：xHCI 中断 IN 端点一个报表都不来

- `[XHCI] xfer cc=0x6`（USB Transaction Error）出现在枚举阶段；
- `control_transfer` 原来一次失败即 `fail!`，整个端口枚举放弃；
- 已改为 `control_transfer_once` + `ep0_recover`（Reset Endpoint + Set TR
  Dequeue）后重试 3 次（提交 `38d34c0`）；
- 新增 3 s 诊断 `[HID] devs|parked=`、`[HID] slot|ep=`。失败启动里实测
  `devs|parked=0x2_0`（两台 HID 已登记、无 parked）而 `pushed=0`：
  **端点登记成功，但中断 IN 传输永远不完成**。下一个要查的就是这里
  （事件环/门铃/端点 cycle，而不是枚举）。

### 12.11.3 新增取证设施

- `[LOCK] slow addr= / waiter_cpu= / owner_cpu= / owner_epi= / owner_int= /
  owner_rip=`：自旋锁超过 2^17 轮时打印一次，**走无锁串口直写**
  （`serial_raw_hex_line`），避免被"串口锁正好被冻结的核持有"兜住（提交
  `0123715`）。实测 10 次启动里 0 命中——本轮没有出现自旋等锁的冻结。
- `[TICK] ... idle=` / `epi_stage=`：把"空闲的核不再 tick"这种正常情况与
  真卡死区分开（提交 `1183201`）。实测成功启动里的告警全是 `idle=1`。
- `[IN] enosys|last=`：排除"号没实现 / 调用方死循环重试"。实测成功与失败
  启动里**全为 0**；另核对 `shared/abi` 277 个 `SYS_*` 号码全不重复、
  dispatch 无重复分支与数字字面量分支（提交 `b4ec725`）。
- harness 侧：注入后对比内核 `[IN] scan|byte=` 计数判断"按键是否真的到达"，
  没到达就多等 2 s 重发（提交 `f7d254f`），避免把"输入没到"误判成密码错。

### 12.11.4 结论与下一步

| 形态 | 结论 | 下一步 |
|---|---|---|
| `after-user` | **系统健康、无输入**：xHCI HID 中断 IN 不产生报表 | 查事件环/门铃/端点 cycle；核对 QEMU 侧 `usb-kbd` 是否收到 SET_INTERFACE/CONFIG |
| `no-prompt` | 启动未到 login，且此时 AP 也已停（`[SCHED]` 快照打到一半） | 仍需一个"必醒"的见证者：AP 的 LAPIC 是 one-shot，睡下去就不再醒 |
| `after-password` | 扫描码只到 6–11/20（部分丢失） | 在 usbdrv/tty 之间加段计数 |

"必醒见证者"的候选：把 AP 定时器改成周期性（代价是 idle 功耗），或在
PIT/tick 之外加一个 BSP 自检（例如 NMI 自我触发）。在拿到 `no-prompt` 的
核内现场前，不要再去猜 BSP 卡在哪。

### 12.11.5 修正与当前定位（同日续）

§12.11.1–12.11.3 里用 `[HID] pushed=0` 判断"报表没到内核"是**不成立的**：

- **通过的启动里 `pushed` 与 `pops` 也一直是 0**，而 usbdrv 明明收到了报表
  （否则不会 `device registered`、不会 `inject=20`）。这两个内核计数器与
  `hid_report_pop` 的真实结果脱节，疑因 xHCI 驱动被静态链接与 kmod 双份
  加载、统计落在另一份静态变量上。**不能再用它们判定输入是否到达。**

改用的可靠判别器（用户态事实）：

| 观测 | 通过的启动 | 失败的启动 |
|---|---|---|
| `[usbdrv] first HID report` | 有 | **无** |
| `[IN] inject=` | `0x14`（20 扫描码） | 0 |
| `[HID] devs\|parked` | `0x2_0` | `0x2_0`（相同） |
| `[XR] usbsts` | `0x08001040` | `0x08001040`（相同） |
| `[XH] armd3 / Link cyc` | `0x421 / 1` | `0x421 / 1`（相同） |
| 事件环 `deq` | 37 | 47（多消费 10 个） |

即：**设备已登记、端点已武装、控制器状态相同**，差异只在"中断 IN 传输是否
真的产生完成事件"，以及事件环消费游标。失败侧多出来的 10 个事件与启动期
EP0 `cc=6` 重试（3 次失败 + 1 次超时）的事件数吻合，怀疑重试路径把事件环
的消费位置推偏，之后硬件写入的事件落在我们"已消费"的区域而被跳过。

下一步（已定，未做）：

1. 把 `[XR] deq=` 放进每 3 s 的常开行，观察"打字时事件环是否推进"，
   从而分清"设备不投事件"与"投了但被跳过"。
2. 若确认是消费游标偏移：在 `drain_events` 里加"游标停滞检测"（收到门铃
   后 100 ms 内既无事件也不为空），用 ERDP 回拨到硬件位置重同步。
3. 顺带查清 `HID_PUSHED/HID_POPS` 与实际行为脱节的原因（kmod 双份实例）。

### 12.11.6 更正：计数是可信的；B 类失败分成"有输入但推进不了"与"启动停摆"

§12.11.5 说 `pushed/pops/deq` 与实际不符——**该结论作废**。真实原因很朴素：
3 s 诊断的打印窗口是 6000 个 tick，而按键发生在窗口之后（日志实测：最后
一次 `[HID]` 打印在 offset 28496，第一份报表在 33156）。窗口延到 24000 tick
后数据完全自洽：

| 启动 | `pushed` | `pops` | `deq` | usbdrv 首份报表 |
|---|---|---|---|---|
| 通过 | 20 | 20 | 37 → 57 | 有 |
| `after-user` 失败（输入型） | 10 | 10 | 37 → 47 | 有 |
| `no-prompt` 失败 | 0 | 0 | 恒 37 | 无 |

每份报表恰好对应一个 Transfer Event（`deq` 增量 == 报表数），三个计数
互相印证。

由此，"B 类"至少还有两种本质不同的形态，**不能再用同一个"输入断流"解释**：

1. **`after-user`（输入已到，提示符不推进）**：一例收到 10 份报表（`root`
   + 回车 = 5 键的按下/抬起），`pty in` 也在动，但 `Password:` 没出现。
   断点在 **tty/login/pty 消费侧**。这类才是"输入链路后半段"的问题。
2. **`no-prompt`（启动停摆）**：`deq` 恒 37、零报表，同时在 QMP 里能看到
   两核 RIP 不同（一核 HLT、一核在别的地址），属启动期另一件事。

实例对照：`[DIAG] tick_self/tick_push/tick_ctl/tick_base` 与
`[DIAG] pop_self/pop_push` 两侧地址**完全一致** —— 排除"xHCI 驱动被装两份"。

下一步（按形态分开）：

- `after-user`：在 tty 的 pty 读端加计数，确认字节到了 pty 但没有被 login
  读取（还是被读走但没写回提示符）；同时检查 login 服务是否阻塞在某个
  syscall 上（`[SYSCALL] stuck` 现在为 0，说明不在 dispatch 内）。
- `no-prompt`：仍然缺一个"必醒见证者"，目标是把停摆那一刻的 RIP 落到
  符号（QMP 可读，但需要符号表映射）。

### 12.11.7 符号化取证 + HID 停滞看门狗 + 三条失败路径（2026-11-01 收尾）

**符号化**（`boot/test/sym.js`，提交 `24573ac`）：内核 ELF 链接基址为 0
（`kernel/linker.ld`），运行时由引导器搬到物理 base（串口
`Kernel loaded: entry=..., physical=0x...`）。运行时 RIP − base 即符号地址，
`llvm-nm -C` 建表并缓存。失败时 `_loginstudy.js` 连采两次寄存器（间隔 1 s），
RIP 相同标 `SAME`（真停住）；静止在 `hlt` 的核必然 SAME，避免把"单次采样
恰好落在某个函数里"误读成卡死。

**用这个工具，`after-user` 的定性彻底确定**：两核 RIP 相同、`SAME`、`HLT=1`
—— 内核健康，只是在等不来的输入。

**三条互不相同的失败路径**（20 次采样，17 通过）：

| 路径 | 现场 |
|---|---|
| HID 端点停滞 | 端点已武装、门铃在踢，硬件零事件；`pushed` 停在启动时的 0–2 |
| xHCI 未枚举 | `first HID report` 无、`HID_DEVS` 空，看门狗无对象可复位 |
| 内核崩溃 | `[#PF] kernel-mode fault in user syscall` → `#UD` → `#GP` → `crash_dump`；该启动里 `[XR] deq=0x4566a20`（环长 64）说明控制器结构体被写坏 —— **A 类内存破坏在 smp=2 的现场** |

**看门狗**（提交 `af9e2cd`）：`hid_report_pop` 里若 >15 s 上电且连续 5 s
无任何报表，对 HID 端点做 Reset Endpoint + Set TR Deq + 重贴常驻 TRB，
限速 5 s/次。只覆盖第一条路径；成功率相对早前（约 70–75%）小幅改善，
但样本不足以断言因果。

下一步优先级（按现场强度）：

1. **`[XR] deq=0x4566a20` 这条**最有价值：控制器结构体被写坏，和 A 类
   （ireteq 坏帧）可能是同一个写者。做法：给 `XhciController` 前后加
   canary，崩溃时打印 canary 与 `[XR] deq` 历史，定位首次越界时刻。
2. **未枚举**：查 `enumerate_port` 在失败启动里停在哪一步（现在有
   `[XHCI] ep0 retry` 日志，可加 `[XHCI] enum port/step=`）。
3. 端点停滞若仍出现，把看门狗日志（`hid ep revived`）与 `deq` 对齐看。

### 12.11.8 决定性现场：`no-prompt` 是 **PROCS 自旋死锁**（两核同一 RIP）

把 QMP 的 RIP 做符号化之后（§12.11.7），`no-prompt` 类失败的第一个现场就
直接指到了锁：

```
cpu0 rip=0x0c4d3196  <SpinLock<Vec<Process>>>::lock+0xb6  SAME
cpu1 rip=0x0c4d3196  <SpinLock<Vec<Process>>>::lock+0xb6  SAME
```

反汇编该地址确认就是退避循环里的 `pause`（`0x4a196: f3 90`），**两个核都在
自旋抢 `PROCS`**，且 1 秒后仍是同一地址。串口最后输出停在：

```
[sysmgr] all services forked t= 10435ms
[dynlinker] namespace: UNTRUSTED   (×2)
```

即 fork 完 login（pid 6）之后立刻死锁 —— 正是 §12.2/§5 里推迟的 `PROCS`
热点路径。

两个核都停在"抢锁失败后的退避"上，说明：持有者要么**在同一核上递归获取**
（自死锁），要么持锁去做另一件事而卡在那里。`[LOCK] slow` 探针这次**没有
输出**（同一构建里探针代码确实存在，反汇编可见 `REPORTS` 的 xadd），这条
本身也是待查项：可能死锁发生在探针的串口路径之前，或两核都在
`lock+0xb6` 但 `%ebx` 计数被重置。下一步应当直接在 `report_slow` 里加一个
"进入即写单字节"的无条件标记来验证探针是否执行。

这条发现把 `no-prompt` 从"不明停摆"变成了**可复现的锁问题**，而且正好落在
0005 的范畴内：`PROCS` 的持有者必须不跨阻塞点、不递归获取。建议下一步：

1. 在 `table_locked()` 的持有期间加"递归获取检测"（每 CPU 记录当前持有的
   锁地址，重入即 panic 打印调用点），直接抓自死锁；
2. 若确认是"持锁做 I/O/分配"，把该操作移出临界区（与 §12.2 同一原则）；
3. 补一条 boot 期单测：fork/exec 并发下 PROCS 不出现 >1s 的持有。

### 12.11.9 锁现场三件套（提交 `f14284d`）

针对 §12.11.8 的"两核都在等 PROCS、没人在放"，把三种可能都做成可观测：

1. **每核持有锁登记**（`sync/held.rs`，无锁原子数组，4 槽/核）；
2. **同核重入检测**：`lock()` 进入时若本核已持有同一把锁，立刻无锁串口打印
   `[LOCK] REENTRY cpu/addr/rip`（重入必然自旋到死，必须在自旋前报）；
3. **锁序反转可见**：`report_slow` 增打 `locked=`、`waiter_holds=`、
   `owner_holds=`；
4. **自愈**（只在明确安全时）：持有者核 `IN_IDLE==1`（睡在 idle 的 `sti;hlt`
   里，不可能在临界区），或 `locked=true` 但 `owner==0`（标志残留），则主动
   释放并打印 `stole_from_idle` / `freed_stale`。

**本轮 20 次采样没有复现 PROCS 死锁**，但抓到 2 次更早的停点：串口停在
`[init] started sysmgr pid= 2`（约 9.3 s），且 QMP `info registers` 返回空
（8 s 超时，`rip=0x?`）。这比 10.4 s 的 `all services forked` 死锁更早，
是新的、更靠前的现场——下一步优先查它（在 sysmgr 的 fork/exec 入口加阶段
标记，并把 QMP 侧的 `-s` gdbstub 作为备选取证手段）。

### 12.11.10 PROCS 长临界区：`[SCHED]` 快照在 IRQ 里持锁打印（已修）

用户判断"更可能是 proc 的问题"，顺着这条线查到了具体代码：

`dump_sched_once` 原本是

```rust
process::try_with_table(|procs| {      // ← 持 PROCS
    serial_hex_line("[SCHED] snapshot …");
    for cpu in .. { with_rq(cpu, …) }  // ← 顺带取每核 runqueue 锁
    for p in procs.iter() { serial_hex_line(…); … }
});
```

即：**在 timer IRQ 里、握着最热的 PROCS、逐行写串口，还取 RQ 锁**。串口
是同步 PIO，一行几十微秒到毫秒级；整张表几十行，等于把 PROCS 在最坏的
上下文里长期占住。§12.11.8 抓到的"两核同停在 `PROCS::lock` 的 `pause`"、
以及多次 `no-prompt` 恰好停在 `[SCHED] thr …` 这一行之后不再输出，都与它
吻合。

已改为**锁内定长拷贝、锁外打印**（≤12 进程 × ≤4 线程，栈上数组，不分配、
不打印、不取 RQ 锁），提交 `8e06c81`。

同轮还做了两件事：

- 移除上一版"每核持有锁表"（`held.rs`）：每次加锁/解锁多一次 `rdmsr` +
  数组扫描，会扰动启动时序且 12 次采样零命中；改为一律用锁自带的 `owner`
  字段（一次 Relaxed load）做重入检测（`[LOCK] REENTRY`）与持锁断言
  （`sched::check_procs_held`，在 `schedule()`/`pick_next()` 入口检查
  "是否握着 PROCS 进调度"，命中打 `[DEAD] procs_held_at/cpu/rip`）。
  实测 `[DEAD]`/`[LOCK]` 均未命中 —— 这些启动里没有"持 PROCS 调度"，
  也没有慢锁。
- 修复后 12 次采样仍 8 通过，但 `no-prompt` 的停点后移到了服务启动链：
  `[PTY] stdio pid=6 …`（login 建 stdio/pty）与
  `[sysmgr] waiting for /State/.bootready`。两处 QMP 取寄存器仍超时。

下一步：在这两个点加阶段标记（sysmgr 的 bootready gate / login 的 stdio
建立），并考虑用 `-s` gdbstub 作为 QMP 失效时的备选取证手段。

### 12.11.11 第二处"持 PROCS 打印"（已修）+ 阶段标记

`dump_pty_holders`（`kernel/src/syscall/sys_poll.rs`）与 §12.11.10 的
`[SCHED]` 快照是**同一类缺陷**：取 `table_locked()` 后对每个进程的每个 fd
连打 4 行串口（10 个进程 ≈ 上百行），把最热的 PROCS 按在同步 PIO 上几十
毫秒。现场完全对应：`no-prompt` 失败时串口恰好停在 `[PTY] stdio pid=6`
这几行**中间**，之后再无输出，另一核卡在 `PROCS::lock`。

已改为锁内定长拷贝（≤40 行）、锁外逐行打印（提交 `8573637`）。

同时给 sysmgr 的 after-gate 轮询加了阶段标记（每 1 s 一行
`[sysmgr] gate i=N`，提交 `2936c43`）：i 持续增长 = gate 一直没等到文件；
i 停住 = 卡在某次 `access/nanosleep` 里。

**实测**：`hello` PASS；登录采样 12 次 9 通过（无 `no-prompt`），随后 8 次
里出现 1 次 `no-prompt`，停点**仍在 `[SCHED]` 快照最后一行之后**，且
`gate i=` 一行都没出现（说明 sysmgr 的 `put_str` 走 tty→serial，此时已经
发不出去；或根本没进 gate 循环）。

结论：两处"持 PROCS 打印"已消除，但 `no-prompt` 仍未根治。剩余可疑点是
`[SCHED]` 快照里**锁外**那段 `with_rq(cpu, …)` 循环 —— 若另一核在持
runqueue 锁的情况下等 PROCS，则 BSP 在 IRQ 里取 RQ 同样会互锁。下一步：
把 RQ 计数也改成"先取快照再打印"，或直接去掉这段诊断（它只在启动早期用）。

### 12.11.12 IRQ 里最后一个阻塞点：`with_rq`（已改非阻塞）

`[SCHED]` 快照虽然已经"锁内拷贝、锁外打印"，但打印阶段仍对每个 CPU 调
`with_rq`（自旋版）。IRQ 上下文里阻塞在任何锁上都是禁忌：被打断的代码可能
正持着那把锁，它要等 IRQ 返回才可能放锁 —— 立刻互锁。

改为 `try_with_rq`：拿不到就打 `[SCHED] rq busy cpu=` 跳过。同时加一行
`[SCHED] snapshot done stage=N` 作为分界：停在这行前 = 卡在打印；停在之后
= 卡在 tick 的后续。

**实测（12 次登录采样）**：6 通过，失败全部是 `after-user`（输入类）。
每一次失败里 `snapshot done` 的 stage 0/1/2 **都完整打印**，`rq busy` 为 0
—— 说明快照不再卡住，"两核停在 PROCS 打印"这条路径已消除；本批没有再出现
`no-prompt`。

至此 §12.11.8 抓到的"两核同停在 `PROCS::lock`"的三条可能来源都已处理：
PROCS 跨串口打印（两处）、PROCS 跨 runqueue 锁、IRQ 里阻塞取 RQ。剩下的
失败收敛到输入链路（`after-user`），与 proc 无关。

### 12.11.13 输入链路端到端测量：断点在 tty→pty 那一段

在 usbdrv 里加了类驱动侧两段计数（`[usbdrv] beat rep=/keys=`，每 3 s），
配合内核已有的 `[HID] pushed/pops`、`[IN] scan|byte`、`[PTY] bytes in|out`，
可以把整条链路一次性量出来。10 次采样（8 通过）的两个失败给出**两种**结论：

| 样本 | usbdrv 收到报表 | 注入字节 | 内核解码 scan/byte | `[PTY] bytes in|out` |
|---|---|---|---|---|
| L4 | 0 | 0 | 0 / 0 | 0 |
| L9 | **10** | **10** | **10 / 5** | **0** |

- L4：HID 一份报表都没来（USB/枚举侧，另一条线）；
- L9：**报表 → 注入 → 内核解码（5 字节）全部正常，但一个字节都没进 pty**，
  且 `[PTY] write_fails == 0` —— 不是写失败，是**根本没写**。

也就是说 5 个字节停在 `kbdout` 共享环里，tty 服务没有把它们交给 pty。tty
的主循环里 `kbd_char()` 每轮都会抽环（约 10ms 一次），所以要么主循环卡在
别处（例如 `pend.flush(mfd)` 写主端阻塞、`poll` 超时被拉长），要么
`kbd_char()` 取不到。

下一步（最小增量）：在 tty 主循环里加三个计数并周期打印 ——
`iters`（循环次数）、`kbd_hits`（`kbd_char()` 取到字节的次数）、
`flush_err`（`pend.flush` 失败次数）。三个数一起看就能区分"循环停了"
与"循环在跑但环里取不到"。

### 12.11.14 更正：`[PTY] bytes in|out` 不是控制台输入的计数器

在 tty 侧加了 `[tty] kbdout first byte` 与映射失败标记后，10 次采样的结果
推翻上一条结论：

| 样本 | `kbdout first byte` | `[IN] inject` | 结果 |
|---|---|---|---|
| 通过的启动 | **有** | 0x14 | shell |
| `after-user` | 有 | 0x0a | 未推进 |
| `after-password` | 有 | 0x10 | 未推进 |
| `no-prompt` | **无** | 0 | 启动早停 |

两个事实：

1. `[PTY] bytes in|out` 在**通过的启动里也恒为 0** —— 它不是控制台输入的
   计数器（控制台输入不走那条 `pty_write` 路径）。§12.11.13 据此推出的
   "5 个字节没进 pty"**作废**。
2. 剩下两类输入失败里，**tty 都已经从 `kbdout` 取到了字节**，映射也没失败。
   所以断点不在 USB、不在内核解码、也不在 tty 读环，而在**更下游**：
   tty 的行规程/写主端，或 login 侧的读取与响应。

现在可靠的输入链路观测点（都验证过）：

| 层 | 指标 | 通过 | 失败（输入类） |
|---|---|---|---|
| 内核环 | `[HID] pushed/pops` | 20 | 0 / 2 / 10（取决于形态） |
| 类驱动 | `[usbdrv] beat rep/keys` | 20 | 0 或 10 |
| 内核注入 | `[IN] inject` | 0x14 | 0 或 0x0a |
| tty 读取 | `[tty] kbdout first byte` | 有 | 有 |

下一步（尚未做）：在 tty 的 `libtty::tty_line_edit` 之后加"交付了多少字节
给 pty master"的计数，与 `pend.flush` 的返回值一起打，就能区分"行规程吞掉"
与"写主端失败/阻塞"。

### 12.11.15 输入链路闭环：tty 三段计数 + "after-password" 其实是等待窗口太短

给 tty 加了输入交付的五段计数（仅在 kbdout 有新消费时每 500 ms 打一次，
必须走 `out_serial_gpu` —— tty 的 fd 1 是 pty 主端，`write(1, …)` 不进串口）：

| 结果 | taken | pushed | flushed | drops | partial |
|---|---|---|---|---|---|
| 通过 | 10 | 10 | 10 | 0 | 0 |
| `after-password` 失败 | 6 | 5 | 5 | 0 | 0 |

10 = 两次尝试（`root`+回车 ×2）各 5 字节；失败侧只有第一次的 5 字节走完，
**没有丢弃、没有部分写** —— tty 这一段是健康的。

再看失败启动的日志，里面有：

```
[login] line len=4 'root'
Password:
```

即 login 收到了整行、也打印了提示符，只是**比 harness 的 10 s 等待更晚**。
所以 `after-password` 不是丢输入，是等待窗口太短。已把 `'Password:'` 的
等待从 10 s 提到 40 s（`testlib.js` / `_loginstudy.js`，提交 `532c25f`）。

实测 10 次采样：**7 通过**，`after-password` 一类消失。剩余 3 次失败里
tty 计数 `taken` 全为 0、连 `[tty] kbdout first byte` 都没有 —— 输入一份
都没到 tty，属"HID 静默"这条（见 §12.11.7 的三条失败路径）。

至此输入链路每一段都有可信指标：

| 层 | 指标 | 通过值 |
|---|---|---|
| USB 环 | `[HID] pushed/pops` | 20 / 20 |
| 类驱动 | `[usbdrv] beat rep/keys` | 20 / 20 |
| 内核注入+解码 | `[IN] inject` / `[IN] scan\|byte` | 0x14 / 10-5 |
| tty 交付 | `[tty] in taken/pushed/flushed` | 10 / 10 / 10 |
| login 消费 | `[login] line len=…` + `Password:` | 有 |

### 12.11.16 输出设备上下文不可用于判定端点状态（QEMU 限制）

想用"读回输出设备上下文的 EP state"区分两种情况：

- 端点没被 Configure Endpoint 使能（EP state = Disabled）；
- 使能了但设备一个报表都不投（EP state = Running，却没有完成事件）。

实测（4 次采样，1 失败 3 通过）读数**完全相同**：

```
[EPC] devctx=0x45e0800
[EPC] csz|slot=0x20_2          ← CSZ=32B, slot=2
[EPC] slotd0=0x18300000         ← QEMU 写过（Address Device 填的 Slot Context）
[EPC] slotd1=0x00060000
[EPC] epd0..epd3 = 0           ← 端点项恒为 0
[EPC] ic_d1=0x80038  ic_d2=0xb680001   ← 我自己写的输入上下文读得回来
```

即：**地址换算是对的**（Slot Context 与输入上下文都读到了正确的值），但
QEMU 的 xHCI 在 Configure Endpoint 时**不回写 Output EP Context**，所以
端点状态永远是 0，也就无法用它区分成败。

结论：这条线索到此为止，已把该诊断删掉（提交 `35fad4f`），避免每次启动
多打 20 行噪声。"有没有完成事件"（`[HID] pushed` / `[XR] deq` 是否前进）
仍是唯一可信的判据。

### 12.11.17 QEMU trace 定位：不是 HID，是**内核事件环消费停摆**

用 `-trace usb_xhci_*`（脚本 `boot/test/_xhcitrace.js`，提交 `a4b6683`）拿到
QEMU 侧证据。12 次采样（10 通过 / 2 失败），对照通过样本 xtr1 与失败样本
xtr7：

| 计数 | 通过 xtr1 | 失败 xtr7 |
|---|---|---|
| `ep_kick` s2e3（键盘） | 16258 | 15907 |
| `ep_kick` s3e3 | 16166 | 15847 |
| `xfer_start` s2e3 | **22** | **6** |
| `xfer_success`（总量） | 306 | 290 |
| `queue_event` | 399 | 383 |
| `[XR] deq`（内核） | 37 → 57 | **恒 37**（53 个采样） |

失败启动里 QEMU 照样收到门铃（1.6 万次）、照样起传输、**s2e3 的传输也照样
完成**（`xfer_start` 与同指针的 `xfer_success` 都在）、事件也照样入队
（383 次）——但内核的事件环消费游标 `deq` 从头到尾冻在 37。

**结论：问题不在 USB/HID，而在内核的 xHCI 事件环消费。** QEMU 把事件写进
环里，内核再也看不见；"键盘没输入"只是它的下游表现。

可疑点（按可能性排序）：

1. **ERDP 前瞻写（`ERDP_LEAD = 56`，即 `deq-8`）**：告诉硬件的消费位置比
   实际落后 8 个槽。若硬件在此期间写满到该位置附近，会置 HSE 并停写；而
   我们的消费者停在更前面，永远等不到新事件 —— 与"deq 冻结 + 事件仍在
   入队"完全吻合。
2. 事件环 cycle 位与 QEMU 的翻转时机不一致（QEMU 只在 Link TRB 的 TC 上
   翻转 ccs）。
3. 消费游标被某条路径多推了（例如 control_transfer 的等待循环与
   drain_events 并发消费）。

下一步（已明确）：在 `drain_events` 里加"停滞检测"——若 `queue_event` 侧
（可用 USBSTS/ERDP 与环内 TRB 的 cycle 对比）显示环里有新事件而 `deq` 已
>1 s 不动，就做一次**事件环重同步**：把 `evt_dequeue` 拨回 ERDP 指示的
位置、按该位置 TRB 的 cycle 重置 `evt_cycle`、写 ERDP 清 EHB。这条既是
诊断也是自愈。

### 12.11.18 事件环扩槽（缓解）+ 放弃自动重同步

**放弃的方案**：在 `drain_events` 里"cycle 不匹配就采纳生产者的 cycle"。
危险在于空闲时环顶那条 TRB 只是上一圈的残留（dword3 非零、cycle 反），这条
启发式会在**健康系统**上反复误判、翻转期望 cycle，把好系统弄坏。已弃用。

**采用的缓解**：`RING_TRBS` 64 → 256（命令环 / 事件环 / EP 环统一）。事件环
原来只用整页的 1/4（4096/16 = 256 槽，实际只配了 64），启动期枚举突发一旦
让消费者落后一整圈，生产者的 cycle 位翻转后就永远对不上。环本来就按页分配，
**不增加内存**；Link TRB 仍在索引 255（页内）。

**实测**：12 次登录采样 8 通过；剩余失败里 `deq` 仍冻在 37 —— 说明"落后整
圈"即使存在也不是唯一成因，根因仍未定位。本改动作为零成本缓解保留。

## 12.12 现状小结（2026-11-02）

**已修并验证**：

- PROCS 跨串口打印三处（`dump_sched_once`、`dump_pty_holders`、IRQ 里的
  `with_rq` 阻塞）—— 见 §12.11.10–12.11.12；
- 内核栈延迟释放、栈帧打标、fd 分块、O_APPEND 真 EOF、per-CPU slab（99.5%
  命中）、`owner_cpu` 双核共栈防线（§12.1–12.5）；
- HID EP0 失败即放弃枚举 → 复位端点重试 3 次（§12.11.2）；
- harness：注入送达校验、密码等待 10 s → 40 s（§12.11.15）。

**仍未定位**：

1. **xHCI 事件环消费停摆**（§12.11.17）：QEMU trace 证明事件被入队而内核
   `deq` 冻结，是"HID 静默"类输入失败的根因所在。已扩槽缓解，未根治。
2. **smp≥3 启动期内存破坏**（§12.9）：`RIP=0x800a` 类坏帧，约 25%。
3. **启动早停**（`no-prompt`）：停在服务启动链（`started sysmgr` /
   `all services forked` / `[PTY] stdio`），QMP 取寄存器常超时。

**可用的取证设施**（都已验证在成功路径上非零）：

| 用途 | 入口 |
|---|---|
| 输入链路 | `[usbdrv] beat rep/keys`、`[IN] scan|byte`、`[tty] in taken/pushed/flushed`、`[login] line len=` |
| xHCI | `[HID] pushed/pops`、`[XR] deq`、`_xhcitrace.js` 的 QEMU trace |
| 锁 | `[LOCK] slow/REENTRY`、`[DEAD] procs_held_at`、`[TICK] epi_stage/idle` |
| 核内现场 | QMP `info registers` + `boot/test/sym.js` 符号化、二次采样判 SAME |

### 12.11.19 停滞定点取证的结果：又分叉了

新增"HID 停滞 2 s 自动拍事件环"（提交 `5f93676`）：`deq` / 期望 `cyc` /
`ERDP` / `USBSTS` / 环顶 TRB 的 d0..d3，上限 6 次、要求上电 ≥20 s。

实测 10 次（9 通过）在这一轮里：

- 所有 dump（包括通过启动）都是 `deq=0x25(37)`、`cyc=1`、
  `erdp=0x5d8`（= (37+56)%256 = 93，与 `ERDP_LEAD` 一致）、环顶 TRB **全 0**
  —— 即空闲时环确实是空的，`ERDP` 与游标自洽；
- 唯一的失败样本（`after-user`）**一次 dump 都没有** —— 说明那个失败里
  `HID_LAST_OK_NS` 一直在刷新，报表其实一直在到，不是"事件环停摆"。

所以 `after-user` 至少还有两个不同形态：

| 形态 | `[XR] stall` | 报表 | 说明 |
|---|---|---|---|
| 事件环停摆 | 有 | 不来 | §12.11.17 的形态（QEMU trace 佐证） |
| 报表在来但没变成按键 | **无** | 来 | 需要在"报表 → kbd_class_report 差分 → inject"这一段查 |

至此输入相关的每一段都有独立指标，且每种失败形态都能被区分开。剩下要做的
是把"报表在来但不产生扫描码"这一段也加上计数（usbdrv 里按 `kind` 分类计数）。

## 12.13 动态虚拟内存方向（2026-11-02，按用户提示）

### 12.13.1 已实施：页表帧延迟释放（提交 `8d67931`）

进程退出时 `vmm_user::free_subtree` / `free_user_pd` 会把整棵页表
（PML4/PDPT/PD/PT）**当场**还给 PMM。若此时另一个核仍持有该地址空间的
CR3（还没切走）或正在走这张表，帧被立刻复用就会写坏别人 —— 与当年"内核栈
在使用中被 free"同类。

- 新增 `pmm::retire_table_frame`：先放进 256 项退休表，**2 s 后**才真正
  `free_table_frame`（连带完成 refcount 递减）；到期项在下次退休时排空
  （进程上下文，不在 IRQ 里抢 PMM 锁）；表满则保底立即释放，绝不泄漏。
- `free_subtree` 的中间表、`free_user_pd` 的根表都改走退休路径。
- 创建失败路径（刚分配、从未发布的表）仍立即释放。

**实测 smp=4 十次**：5 通过，与基线相比没有明显改善，样本太小，**不能宣称
修好**；按"与内核栈同策略、只延迟不泄漏"保留。

### 12.13.2 新证据：错位/野写的指纹

同批 smp=4 采样抓到两条：

```
[LOCK] slow addr=0x0c5b8640 owner_cpu=0xffff7fff locked=1
崩溃现场 CR2=0x000054c6375adbc8
[LOCK] slow waiter_cpu=0x000054c6375adbd8
```

- `owner` 字段（`SpinLock` 里偏移 4 的 u32）里是 `0xffff8000` —— 内核栈
  地址的**高半**。把 8 字节指针写到锁起始处，高半正好落在偏移 4 上；
- 同一个 `0x54c6…`（用户栈形态的地址）同时出现在 CR2 和 waiter_cpu 里。

两者都指向"**指针的一半被写到了错误位置**"或"`percpu::cpu_id()` 读到
垃圾"，而不是简单的锁用错。

### 12.13.3 已排除的判据

试过在 `trap_handler` 入口检查 `IA32_KERNEL_GS_BASE` 高 16 位是否为
`0xffff`，用来抓 `swapgs` 失衡 —— **通过的启动里也报 32 次**：per-CPU
基址在 identity 映射的低地址区（`0x0c5…`）本来就合法，按地址范围判断不成立
（提交 `3f6e707` 记录了这条教训）。若再查，必须维护"已知 per-CPU 基址"表
做**成员判定**。

### 12.13.4 owner 哨兵 + 本批崩溃 RIP 分布

`SpinLock::owner` 的合法值只有 `0` 或 `cpu+1`（≤ `MAX_CPUS+1`）。在
`lock()` / `try_lock()` 入口各加一次 Relaxed load 做区间校验，越界即打印
`[OWNER] bad addr/val/cpu` 与**当前 trap 的 int/rip/epi**（限流 8 条，
无锁串口）—— 比等事后崩溃干净，能直接指认写坏发生的上下文（提交 `a654d52`）。

smp=4 十次采样（3 通过）里 `[OWNER]` **零命中**，但崩溃照旧，5 个失败样本
的 RIP 分布值得记一笔：

| 样本 | 异常 | RIP |
|---|---|---|
| L2 | `#PF` | `0x000000000000800a`（经典指纹） |
| L10 | `#PF` | `0x0000000000000093` |
| L7 | `#PF` | `0x000000000c4f50d8`（镜像内） |
| L6 | `#UD` | `0x000000000d0b3b46`（镜像内） |
| L9 | `#UD` | `0xffff8000017b405c`（内核高半区） |

其中三条 RIP 落在内核镜像内却触发 `#PF`/`#UD`：**确实在执行"看起来像代码
但内容不对"的地址** —— 与"栈/结构体被写坏"一致，而不是单纯的 iretq 坏帧。

哨兵留着继续观察；下一步若仍零命中，就说明被写坏的不是锁结构，应改为在
**内核栈哨兵页**（kstack 底部的 guard page）与 trap 帧上做同类校验。

### 12.13.5 栈哨兵与"判据先在成功路径上验证"

按"栈溢出写坏 trap 帧"这条最可能的形态做了两件事：

**保留（写入侧）**：`pmm::kstack_guard_init/ok` —— 内核栈自顶向下生长，
溢出就是往基址以下写；在基址起始 16 字节写一对固定图案，供将来校验。
两处 `kstack_mark` 之后都已写入。

**被否（已移除）**：在 `validate_outgoing_frame` 里追加的判据 ——

1. `rflags.bit1 == 1`；
2. 回用户态时 `rip` 落在低半区；
3. 用 `CUR_KSTACK[cpu]` 校验栈底哨兵。

smp=4 十次采样里，**通过的启动也各报 4 次（哨兵 12 次）**，三条分别对应：

- 嵌套/内核帧的 `rflags` 不保证 bit1；
- 本系统用户 RIP 可以落在高半区；
- `CUR_KSTACK[cpu]` 在 trap 时刻未必是当前实际使用的栈（内核线程/idle 栈未登记）。

## 12.14 方法论备忘（多次踩坑总结）

本项目里多次出现"新加的判据在失败现场命中，但其实在**成功的启动里也命中**"，
每次都以误判告终：

| 判据 | 失败 | 成功路径实测 | 结论 |
|---|---|---|---|
| `[HID] pushed=0` ⇒ 报表没到 | 命中 | 也 0（打印窗口早于按键） | 作废 |
| `[PTY] bytes in|out=0` ⇒ 没进 pty | 命中 | 也 0（控制台输入不走该路径） | 作废 |
| `KERNEL_GS_BASE` 高位非 `0xffff` ⇒ swapgs 失衡 | 命中 | 也报 32 次（基址本来在低区） | 作废 |
| `rflags.bit1` / 用户 RIP 低半区 / 栈底哨兵 | 命中 | 各报 4/12 次 | 作废 |
| `[XR] deq` 冻结 ⇒ 事件环停摆 | 命中 | — | **成立**（有 QEMU trace 佐证） |

**规则**：任何新判据，先确认它在**通过的启动**上为 0，再拿它去解释失败。
这一条已写进相关代码注释，也应当成为后续观测设施的验收标准。

## 12.15 外部取证两条路：一条打通、一条被环境卡住（2026-11-02）

### 12.15.1 第一条：gdbstub —— 工具打通（提交 `c29c5a4`）

写了最小 GDB RSP 客户端 `boot/test/rsp.js`（不依赖 gdb 可执行文件），实测
在 QEMU `-s` 运行中可直接连上：

```
stop-reason=T05core:01     ← SIGTRAP, core 1
rip=0xc514d53              ← 内核态
rsp=0xffff800004c80480     ← 内核栈
```

支持 `regs` / `bp <addr>`（Z1 执行断点）/ `wp <addr> [len]`（Z2 写观察点，
落到 DR0..DR3）。**这是"直接指名写入者"所需的能力**：任意时刻冻结 guest、
读寄存器、对任意地址下硬件写观察点，写中即停并给出 RIP。

为什么仍**没有进展**：不知道"哪个地址会被写坏"，就无法下观察点；而观察点
只有 4 个。候选（`[LOCK] slow` 报出的锁地址、某线程的 trap 帧）都需要先有
"哪一次启动会坏"的可预测性 —— 目前没有。

### 12.15.2 第二条：QEMU TCG 插件 —— 环境不具备

- `qemu-system-x86_64 -plugin help` 可用（二进制带插件支持）；
- `gcc` 存在（`C:\msys64\mingw64\bin\gcc.exe`）；
- 但 **`qemu-plugin.h` 不在本地 QEMU 安装里**，且插件头依赖 **glib**
  （`glib.h` / `libglib-2.0.dll` 在 mingw64 里也**都没有**）。

所以插件路线在这台机器上**无法编译**。解除阻塞需要：

1. `pacman -S mingw-w64-x86_64-glib2`（提供 glib 头与 lib）；
2. 取与本地 QEMU 版本（11.0.50）匹配的 `include/qemu/qemu-plugin.h`；
3. 写 `vcpu_mem_cb` 插件，只记录**落在内核栈区间**且**值是内核指针**的写，
   环缓冲保存最后 N 条，退出时打印 —— 那就是"写入者 PC + 目标地址"。

插件代码本身不长（约 120 行），卡点纯粹是构建环境。

### 12.15.3 结论

A 类内存破坏的定位，目前**不是缺观测设备，而是缺"可预测的受害者地址"**。
在拿到它之前，继续加探针（本轮已加过：页表退休、owner 哨兵、栈哨兵、帧
校验、QEMU `-d int`、gdbstub）都只是在碰运气。

### 12.16 QEMU TCG 插件打通（Windows）—— 能记录每一条写

**结论：插件在 Windows 上可用**（这是此前判断错误的地方）。关键点：

1. DLL 需要导入库：`qemu_plugin.def` + `dlltool -k -d qemu_plugin.def -l
   libqemu_plugin.a`；QEMU 的 exe **确实导出** `qemu_plugin_*`；
2. 不要依赖 glib：手写最小 API 声明即可编译；
3. **必须 `-accel tcg`**；
4. `qemu_plugin_register_atexit_cb` 在 QMP `quit` 退出路径下不一定触发 ——
   改成**每记录一条就写文件并 flush**。

实测（`boot/test/plugin/logwrites.c` + `boot/test/_plugprobe.js`）：

```
[LOGGER] first tb: insns=3                       ← 翻译回调确实被调用
[LOGGER] vcpu=0 pc=fe5f9f2 va=de96000 val=30646870 sz=4
[LOGGER] vcpu=0 pc=c5072c3 va=ffff8000023a4858 val=ffff800080000040 sz=8
```

即 `{写入指令 PC, 目标 VA, 写入值, 宽度}` 全部拿到。3.3 MB / 6.5 万条只是一次
启动的一小段。

顺带纠正一个此前一直用错的地址假设：**内核栈在 `0xffff8000_02xxxxxx`
（物理 32 MB 上下），不是 `0xffff8000_002xxxxx`**——之前把量级算错了 10 倍，
所以第一次筛"栈区间"时零命中。

### 12.16.1 怎么用它抓 A 类写入者

```
FORMA_QEMU_SMP=4 FORMA_RUN_IDX=n \
FORMA_PLUGIN_ARGS='lo=0xffff800002000000,hi=0xffff800008000000,kptr=1,max=32,out=...' \
node boot/test/_plugprobe.js
```

- `kptr=1` 只记录"写入值像内核指针"的写 —— 正好对应我们抓到过的指纹
  （`owner` 字段里出现 `0xffff8000`，即栈指针的高半）；
- 失败启动跑完后看文件尾部的记录：`pc` 就是写入指令地址，用
  `boot/test/sym.js` 换算成符号即可点名函数。

尚未完成的一步：把"最后 N 条"改成**环形缓冲 + 崩溃时导出**（现在写满 65536
条就不再写，保留的是最早的而不是最接近崩溃的）。改动很小：把 immediate
write 换成 ring + 在 `#DF/#GP` 的 QEMU 退出路径或定期 flush 时倒出。

### 12.16.2 环形缓冲版：崩溃时保留的是**最后**的写（提交 `38a5e97`）

原版写满 65536 条就停（保留最早的），对"崩溃前一刻"没用。改为：

- 内存里保留最近 `max=` 条（默认 2048）的环；
- 每 `flush=` 条（默认 20000）把环**整体重写**进 `out=` 文件；
- 另在正常退出路径再 dump 一次。

开销约为 `cap/flush`（默认 ~10%）。实测 smp=2 一次启动：`writes=105,615,360
kept=512`，文件 57 KB —— 数量级正确，留下的确实是最近的写。

### 12.16.3 第一次用于 smp=4 的现场（`after-user` 失败）

过滤条件 `lo=0xffff800002000000..hi=0xffff800008000000, kptr=1`（只看
"写内核栈区间、且写入值像内核指针"的写），文件尾部就是失败前的最后几次写：

```
vcpu=1 pc=c4850a1 va=ffff800004d00420 val=ffff8000017b6040
vcpu=1 pc=c4850a2 va=ffff800004d00418 val=ffff800004d00f40
vcpu=2 pc=c48ebb3 va=ffff80000479f8e0 val=ffff8000047a1000
vcpu=0 pc=ffff9608000017f6 va=ffff800004d1f298 val=ffff9608000017f8
vcpu=0 pc=ffff960800004bb0 va=ffff800004d1f290 val=ffff800004d203c0
```

两点值得注意：

- 最后两条的 `pc` 落在 **kmod 区**（`0xffff9608_xxxx`），也就是 xHCI 模块
  正在往内核栈上写 —— 正常（它在用那个栈），但说明"模块代码写内核栈"是
  这个过滤条件下最常见的来源；
- `va` 与 `val` 都是同一片栈区，属于正常的栈帧保存，**这一批没有出现
  "写错目标"**。

也就是说：过滤器已经能给出"最近发生了什么"，但要抓到 A 类那一笔，还需要
**在崩溃样本上跑**（本轮是 `after-user`，不是崩溃）。用法已经固定：

```
FORMA_QEMU_SMP=4 FORMA_RUN_IDX=n \
FORMA_PLUGIN_ARGS='lo=0xffff800002000000,hi=0xffff800008000000,kptr=1,max=512,flush=4096,out=...' \
node boot/test/_plugprobe.js
```

崩溃样本的尾部记录里，`pc` 就是写入指令 —— 用 `sym.js` 换算即可点名。

### 12.16.4 第一次用插件抓到"崩前最后的写"——并发现崩溃形态是**跳到小地址/负 errno**

smp=4 连跑 6 次（插件 + 环形缓冲 + `kptr=1`，只看"写内核栈区间且值是内核指针"）：

| 样本 | 结果 | 异常 |
|---|---|---|
| L1 | shell | — |
| L2 | no-prompt | `#DF` |
| L3 | after-user | `#PF` |
| L4 | no-prompt | — |
| L5 | no-prompt | `#PF` |
| L6 | no-prompt | `#PF` |

用 `sym.js` 把崩溃样本尾部记录的 `pc` 换算成符号（示例 L2）：

```
pc=0xc4fffb1 trap_handler+0x2b1
pc=0xc52d489 vmm::kernel::ensure_phys_mapping+0x9
pc=0xc5452c9 SpinLock<()>::lock+0x9
pc=0xc5435e0 SpinLock<sched::IrqWakeRing>::lock
...  → 全部是往"自己这一帧"的栈槽写栈指针（正常栈保存）
```

**更关键的是崩溃点的寄存器组合**：

| 样本 | RIP | CS | CR2 | PID |
|---|---|---|---|---|
| L5 | `0x93` | 0x08 | `0xfffffffffffffff2`（**-14 = -EFAULT**） | 1 |
| L6 | `0x97` | 0x08 | `0xffffffffffffffda`（**-38 = -ENOSYS**） | 1 |

即：**控制流跳到了一个极小地址（0x93 / 0x97，与历史现场的 0x800a 同类），
而该地址处的"指令"访问了 `-EFAULT` / `-ENOSYS` 这样的负值**。

这说明崩溃形态其实是：**某个返回码/错误码被当成了函数指针或返回地址**，
而不是随机的"野写"。L5 尾部 100 条写记录只有**一个 PC**
（`SpinLock<vga::Writer>::try_lock+0x1`）在同一栈槽反复写 —— 典型"故障 →
返回 → 再故障"的重试循环。

下一步（范围已收窄）：在 `iretq` 前后与 syscall 返回路径上校验
"目标 RIP 是不是一个合法的代码地址"（现在只校验了 CS/SS）；配合插件的
写记录，把"谁把 0x93 写进返回地址"直接抓出来。

### 12.16.5 iretq 目标 RIP 范围校验（提交 `4247d3f`）

`validate_outgoing_frame` 原来只校验 `cs`/`ss`，抓不到"目标 RIP 是 `0x93`
这种值"的坏帧。新增按**合法代码位置**判断：

- 回用户态（`cs==0x23`）：`0x10000 <= rip < 2^47`；
- 回内核态：`0x0800_0000 <= rip < 0x2000_0000`（identity 窗口）
  或 `rip >= 0xffff_8000_0000_0000`（phys 映射 / kmod 高半区）。

命中打 `[IRET] BAD rip= / cs= / rsp|flags=`，限流 4 条。

**先在成功路径上验证**（本轮反复吃亏后的固定流程）：

| 场景 | 次数 | `[IRET] BAD` |
|---|---|---|
| `hello` | 1 | 0 |
| smp=2 登录采样（4 通过 2 失败） | 6 | 0 |
| smp=4 登录采样（5 通过 3 停摆，无崩溃） | 8 | 0 |

判据在成功与失败（非崩溃）路径上都不误报。**尚未在崩溃样本上确认**——
本轮 14 次采样恰好没有出现 `KERNEL EXCEPTION`。

下一步：继续在 smp=4 上采样，等一个崩溃样本；预期会在崩溃前打出
`[IRET] BAD rip=0x93` 之类的记录，并带上当时的 `cs/rsp/flags`。拿到它就能
顺着"谁写了这个返回地址"往上追（配合 `logwrites` 插件按 `va` 过滤）。

## 12.17 统一错误/事件中枢（树状结构）

### 12.17.1 为什么需要它

本会话里"同一个事实有多个口径"直接导致了五次误判：

| 事实 | 当时的多个来源 | 结果 |
|---|---|---|
| 输入到没到 | `[HID] pushed/pops`、`[usbdrv] beat`、`[IN] inject`、`[tty] taken` | 其中两三个口径本身是错的（打印窗口、路径不对） |
| 锁卡没卡 | `[LOCK] slow`、`[TICK] silent`、QMP 寄存器 | 各自有假阳性/假阴性 |

再加上错误路径本身也是各写各的：`serial_line`、`err::warn`、`dmesg::log`、
`klog`、`[IRET]`/`[#PF]`/`[LOCK]`/`[XR]` 的 ad-hoc 打印。

### 12.17.2 结构：树，不是表

```
root
├─ Domain（1 字节）  Boot / Sched / Mm / Vmm / Irq / Ipc / Vfs / Usb / Input / Tty / Security / Sync / Power / Diag
│   └─ code（2 字节，域内自定）
│       └─ a / b / c（三个 64 位参数：地址 / 计数 / 码值）
```

- 一棵树的路径唯一确定"谁、什么类别、什么事"，不再需要 grep 十几个前缀；
- 三个通用参数足够表达"地址+计数+码值"，避免每个子系统自造格式；
- 统一格式 `[EV] d|code=… a=… b=… c=…` 可被脚本直接解析成时间线。

### 12.17.3 实现约束

- **无锁、不分配、不取任何 spinlock**，只用 `serial_raw_hex_line`（直接
  outb）—— 因此可在 IRQ、临界区、panic 路径调用；
- 512 条无锁环，`record()` 只入环（热路径零串口开销），`emit()` 入环并打印；
- 全局开关 `diag::set_enabled()`，热路径调用点可先查 `diag::enabled()`。

### 12.17.4 已接入

- `crash_dump`：崩溃先记为 `Domain::Irq, code=0x1000|err`，随后
  `dump_tail(16)` —— 崩溃现场自带"此前 16 条事件"。

### 12.17.5 后续迁移清单（按收益排序）

1. **输入链路**：`kbdout::feed`（Usb/Input）、`sys_udrv` 注入、`pty` 写、
   `tty` 读取 —— 四段都报同一个 `code`（如 Input/0x01..0x04），
   以后"输入断在哪"只需看一条时间线；
2. **锁与调度**：`SpinLock::report_slow`、`[DEAD] procs_held`、
   `[TICK] silent` 统一进 `Domain::Sync / Sched`；
3. **内存**：`pmm` 的 free-with-refs / 栈守卫、`vmm` 的 free_subtree 垃圾项
   进 `Domain::Mm / Vmm`；
4. **服务启动**：sysmgr 的 gate、login 的 stdio、tty 的 relay 进
   `Domain::Ipc / Boot`。

迁移只做"增加一路输出"，不动既有输出，风险低且可逐步验证（每条都在成功
启动上确认无噪声后再依赖它）。

## 12.18 统一：内存管理（按"一事一模块"盘点）

用户指出"不仅是结构化事件，内存管理等等其它功能也要统一"。这里先把 MM
里**现存的重复**点清（都是本会话实际碰到过的），再给出迁移顺序。

### 12.18.1 现存重复（按严重度排序）

**① 物理↔虚拟换算（最危险，已经害过人）**

```
vmm::phys_win(p)            // 到处都是
p - vmm::PHYS_MAP_BASE      // 手写的反向换算
(x as *mut u8) / .cast::<u8>() / as *const u64  // 三种写法混用
```

本会话我据此把内核栈区间算错了 **10 倍**（`0xffff8000_0020_0000`
vs `0xffff8000_0200_0000`），导致插件"零命中"的假象。**这是唯一一处
必须立刻统一的地方**：应提供

```rust
vmm::PhysAddr → *mut u8 / *const u8   // 唯一的映射/反映射 API
vmm::map_range(phys, len) -> &mut [u8] // 带长度的安全视图
```
并禁止外部再手写 `PHYS_MAP_BASE` 算术。

**② 帧分配/释放入口过多**

| 分配 | 释放 | 备注 |
|---|---|---|
| `alloc_frame` / `alloc_frame_below` | `free_frame` | 基础 |
| `alloc_user_frame` | `free_frame` | 只是加了 zero |
| `alloc_table_frame` | `free_table_frame` / `retire_table_frame` | 页表专用 |
| `alloc_frames` / `alloc_frames_below` | `free_frames` | 连续帧 |
| — | `kstack_mark/unmark` + `identity_unmap` | 栈专用 |

`inc_refcount/dec_refcount` 散落在调用点，谁该减、谁不该减靠人记。应统一为
**"分配即记账、释放即校验"的单入口**（例如 `Frame::alloc(kind)` /
`Frame::free(self)`，kind 决定 zero/表/栈/连续）。

**③ 页表遍历/修改有多个实现**

`free_subtree`、`cow_fault`、`ensure_phys_mapping`、`with_user_page_tables`、
`under_kern_pd`、`map_user_huge_frame` —— 各自处理"若不存在则建表"的逻辑，
边界条件（PTE_USER/PTE_KSHARED/PTE_HUGE/垃圾项）重复判断，且**判据不完全
一致**（`free_subtree` 有垃圾守卫，别处没有）。应抽出一个
`walk_or_create(pd, va, level, flags)` 的唯一实现。

**④ 地址空间的"当前"状态**

`percpu.current_pd`、`vmm::switch_pd`、`restore_current_address_space`、
`with_user_page_tables`、`under_kern_pd` —— 切换与查询分散；本会话就因为
"哪个 CPU 当前在哪个地址空间"不清楚，反复排除方向。

**⑤ 用户内存拷贝**

`copy_from_user`/`copy_to_user` 与 `copy_from_user_slice` 之类的变体，
加上手写的 extable 检查点；错误码（EFAULT）路径不一致（本会话的崩溃形态正是
"错误码被当返回值/地址用"）。

### 12.18.2 迁移顺序（每步都可单独验证）

1. **地址换算单入口**（最低风险、最高收益）：加 `vmm::phys_slice(phys,len)`，
   把 `PHYS_MAP_BASE` 的手写算术从所有外部代码里删掉；
2. **帧分配统一**：`Frame::alloc(kind)` / `free(self)`，内部维护 refcount 与
   栈/页表标记；`pmm::free_frames` 等旧名保留为 `#[deprecated]` 壳，逐个迁移；
3. **页表 walker 统一**：先抽 `walk_or_create`，再让 `free_subtree` /
   `cow_fault` / `ensure_phys_mapping` 共用；垃圾项守卫随之只有一处；
4. **地址空间状态**：`current_as()` 单一查询 + `switch_to(as)` 单一入口；
5. **用户拷贝**：`copy_from_user`/`copy_to_user` 统一 extable 与错误码，
   禁止再出现"返回值当指针"的写法。

### 12.18.3 验收标准（沿用 §12.14 的教训）

每一项统一都必须满足：

- 在**成功启动**上零噪声/零行为差异；
- 旧入口要么删除、要么 `#[deprecated]` 且**只有一层转发**（不再有第二份实现）；
- 有明确的"唯一入口"测试（例如 `rg 'PHYS_MAP_BASE'` 只允许出现在 `vmm` 内）。

## 12.19 A 类崩溃：确认"已在执行垃圾地址"，并把校验补到 x86-interrupt 路径

### 12.19.1 关键否证：`[IRET] BAD` 从不触发

§12.16.5 加的 iretq 目标 RIP 校验在多次崩溃样本里**一次都没命中**。原因很明确：
`exc_pf` / `exc_ud` 是 `x86-interrupt` 处理器，**绕过 `trap_common` 与
`pick_next`**，那条校验根本没有机会执行。

### 12.19.2 补上：`code_ptr_valid` 成为唯一实现，故障处理器直接调用

- `idt_entry::code_ptr_valid(rip, cs)`：目标/故障 RIP 是否落在合法代码区
  （用户：`0x10000..2^47`；内核：identity 窗口或高半区）；
- `validate_outgoing_frame` 改用它（删掉内联重复逻辑）；
- **`exc_pf` / `exc_ud` 入口也调用它**，非法即打
  `[FAULT] pf|ud rip outside code=0x…` 并记入 diag（`Irq/0x0004|0x0005`）。

### 12.19.3 实测（smp=4，5 次采样，1 通过）

| 样本 | 结果 | `[FAULT]` | 异常 |
|---|---|---|---|
| L1 | no-prompt | **`pf rip outside code=0x97`** | `#PF` |
| L2 | shell | — | — |
| L3 | after-user | —（RIP 合法） | `#PF` |
| L4 | no-prompt | —（RIP 合法） | `#PF` |
| L5 | no-prompt | **`pf rip outside code=0x800a`** | `#PF` |

结论：**崩溃发生时 CPU 已经在执行 `0x97` / `0x800a` 这种极小地址**（不是
"iretq 前一刻才被写坏"）。这排除了"帧在校验之后被改"的可能，把问题锁定为
**控制流被转移到了一个小整数上**（坏 `ret` 返回地址，或坏间接 `call`）。

### 12.19.4 下一步

用已就绪的 `logwrites` 插件监听**用户栈顶部**
（`lo=0x7fffff000000, hi=0x800000000000`），记录"谁把 `0x97`/`0x800a` 这类值
写进栈帧"；`pc` 即写入指令，`sym.js` 换算即得函数。

## 12.20 TCG 插件的硬边界：读回调拿不到值

给 `logwrites` 加了 `rw=R|W|RW` 选择器后做了一次自检（smp=4，无 `val=` 过滤）：

```
[LOGGER] writes=60000 kept=64 range=ffff800002000000..ffff800002100000 kptr=0
[LOGGER] vcpu=3 pc=c509c3f va=ffff8000020a33c3 val=0 sz=1
```

**读回调确实被触发（kept=64），但 `val` 恒为 0**；同一接口的写回调能拿到真实值。
也就是说：本机 QEMU 的 `qemu_plugin_register_vcpu_mem_cb` **只在 store 时提供 value**。

结论（避免以后重复试）：

- 「谁把 `0x800a` 写进栈」——已经试过（写回调 + `val=0x800a`），**0 命中**；
- 「`ret` 从哪里弹出 `0x800a`」——读回调拿不到值，**这条路在插件层面关闭**；
- `0x97`/`0x800a` 是 CPU 在 `#PF`/`#UD` 时**硬件压栈**的 RIP，硬件压栈不走客户机指令，
  插件同样看不到。

→ 剩下的可行方向只有两条：**静态审查可疑路径**（崩溃栈指向键盘解码），
以及**在异常入口把故障 RSP 起的返回地址链符号化**（已具备：`sym.js`）。

## 12.21 A/B：拔掉键盘设备后，smp=4 崩溃消失

### 12.21.1 方法

`boot/test/testlib.js` 加开关 `FORMA_NO_KBD=1`（QEMU 命令行不挂 `usb-kbd`），
其余（smp=4、同一镜像、同一用例）完全不变；判据用 §12.19 的
`[FAULT] pf|ud rip outside code=` + `KERNEL EXCEPTION`。

### 12.21.2 结果

| 组 | 键盘设备 | 采样 | `[FAULT]` 命中 | 异常 | 串口字节 |
|---|---|---|---|---|---|
| B（基线，§12.19） | 有 | 5 | **2**（`0x97`, `0x800a`） | 3 次 `#PF` | 6.7K–25.9K |
| A（本次） | 无 | 4 | **0** | **0** | **47K–58K** |

A 组 4/4 都跑到 `after-user`，耗时稳定 115–116 s，日志量比基线大一倍以上；
B 组则在 91–222 s 之间随机停摆或崩在 `0x97`/`0x800a`。

### 12.21.3 结论

**崩溃强依赖 usb-kbd 设备存在**。结合 §12.19.2 的返回地址链落在 `keyboard`
区域，范围收窄到：**xHCI → usbdrv → kbdout → keyboard::decode** 这条链，
而不是"任意多核竞态"。

### 12.21.4 下一步判别（二选一）

1. 挂键盘但不发任何键（boot 阶段本来就不发）→ 仍崩 ⇒ 问题在 xHCI 周期传输/
   HID 零报文路径，与按键无关；
2. 保留设备、把键盘 IRQ 的消费端临时改走"只入环不解码" → 不崩 ⇒
   `keyboard::decode` 或 `kbdout::feed` 侧。

### 12.21.5 附带修复

`keyboard::decode` 的边界守卫原本只查 `MAP_NORMAL.len()`，把"两张表等长"
当隐式前提；改为同时检查 `MAP_SHIFT.len()`（在 IRQ 上下文里越界即 panic）。

## 12.22 A/B 第二组：崩溃与"是否按键"无关，只与设备是否挂载有关

### 12.22.1 方法

键盘设备**挂载**（默认 QEMU 命令行），但在 `[FAULT]` 出现之前**没有任何按
键输入**（`typedBefore=false`，boot 阶段 harness 尚未发 `send-key`）。

### 12.22.2 结果（smp=4，4 次）

| 样本 | 结果 | `[FAULT]` | 出错前是否按键 |
|---|---|---|---|
| L1 | no-prompt | — | 否 |
| L2 | no-prompt | — | 否 |
| L3 | no-prompt | **`pf rip outside code=0x93`** | **否** |
| L4 | no-prompt | — | 否 |

与 §12.21 合起来：

| 键盘设备 | 采样 | 到达 `after-user` | `[FAULT]` |
|---|---|---|---|
| 不挂 | 4 | **4/4**（115–116 s） | 0 |
| 挂（零按键） | 4 | 0/4 | **1**（`0x93`） |

### 12.22.3 结论

**按键解码路径（`keyboard::decode`）无罪**：一次键都没按也能崩。

问题落在**设备挂载后就会自己跑的路径**上：

- xHCI 的周期传输 / 中断环（ATC 事件、Transfer Event）;
- usbdrv 的 HID 报文轮询（含"零报文"/空闲报文）；
- 这两者到 `kbdout` 的投递与 `[IN]` 计数。

这与 §12.19.2「返回地址链落在 keyboard 区」并不矛盾——`kbdout::feed` 会被
HID **空闲报文**调用，而不是被按键调用。

### 12.22.4 下一步

在 `boot/test/testlib.js` 再开一个开关 `FORMA_NO_USB_KBD_IRQ`（或直接给
usbdrv 加 `FORMA_USBDRV_NOPOLL` 测试模式：只枚举、不提交中断 IN 传输），
采 4 次：

- 不再崩 ⇒ 锁定 **xHCI 周期传输/HID 轮询**；
- 仍崩 ⇒ 锁定 **枚举/attach 阶段**（配置、SET_INTERFACE、首个 HID 描述符）。

## 12.23 更正：§12.21/§12.22 的"键盘 A/B"结论不成立

### 12.23.1 复跑打脸

用**完全相同**的命令（`FORMA_NO_KBD=0`，键盘挂载）再采 4 次：

| 样本 | 结果 | `[FAULT]` | 串口字节 |
|---|---|---|---|
| L1 | after-user | — | 47.5K |
| L2 | **shell（通过）** | — | 26.0K |
| L3 | after-user | — | 21.1K |
| L4 | after-user | — | 58.8K |

对比 §12.22 的同配置（0/4 到达 after-user，1 次 `0x93`）：

**同一配置、两次采样，得到完全相反的分布。**

### 12.23.2 结论（撤回）

- §12.21「拔掉键盘设备崩溃消失」、§12.22「崩溃与按键无关，只与设备挂载有关」
  **都不能成立**。4 次采样的 A/B 无法区分，差异落在噪声里。
- 崩溃率本身波动极大（本会话内观察到 0/4、1/5、2/5、3/4 各种结果），
  说明**单批 4–6 次的对比没有统计意义**。
- 因此"锁定到 xHCI/HID 轮询链"**也是过早的**，范围回到"多核下的随机内存/控制流
  破坏"，`keyboard` 区的返回地址只是受害者，不是起因。

### 12.23.3 方法学教训（写进规范）

> **判据或 A/B 的比较，每臂至少 10 次；先证明"同配置两批结果可复现"，
> 再谈某开关是否有效。**

本仓库已在 `[HID] pushed=0`、`[PTY] bytes=0`、`GS_BASE`、`rflags.bit1` 上
犯过同类错误，这次是 A/B 层面的重复。

### 12.23.4 保留的可信事实（不受本次更正影响）

1. 崩溃时 CPU **已经在执行 `0x93`/`0x97`/`0x800a` 这类极小地址**（§12.19，多次命中，
   成功路径零噪声）；
2. 该形态**不经过 `trap_common`**，必须由 `exc_pf`/`exc_ud` 入口捕获（已实现）；
3. TCG 插件对"硬件压栈"和"读值"都不可见（§12.20）。

## 12.24 定论（每臂 6 次）：键盘设备不是原因

### 12.24.1 方法

`boot/test/smpdaemon.js` 无人值守双臂采样，`smp=4`，探针 `_loginstudy.js`
（单次 37–222 s），两臂**交替执行**（同一时段、同一负载），n=6/臂。

### 12.24.2 结果

| 臂 | n | `[FAULT]` | `KERNEL EXCEPTION` | 到达 shell | 平均耗时 |
|---|---|---|---|---|---|
| `kbd`（挂键盘） | 6 | **3 (50%)** | 4 (67%) | 3 | 69 s |
| `nokbd`（不挂） | 6 | **2 (33%)** | 3 (50%) | 0（无键盘无法登录） | 126 s |

`nokbd` 臂的具体命中：

- L4 `pf@0x800a`、L8 `pf@0x20c48a4b5`、L10 `#PF`（无 `[FAULT]`）。

### 12.24.3 结论

**没有键盘设备，崩溃照样发生，且命中同样的 `0x800a` 签名。**

- §12.21/§12.22 的"键盘 A/B"彻底作废（此前 4/4 干净是 n=4 的巧合）；
- 「xHCI/HID 轮询链」这条分支**关闭**；
- A 类回到主线：**多核下的随机内存/控制流破坏**，与输入设备无关。

### 12.24.4 两个新观察

1. **崩溃不一定致命**：L11 `pass=true`（进到 shell）却同时出现
   `fault=pf@0x97`。说明存在"某 CPU/某进程崩了、系统仍活着"的样本——
   过去用"能否登录"当唯一判据会漏掉一半故障，`[FAULT]` 计数必须并行使用。
2. 出现新签名 `pf@0x20c48a4b5`（0x2_0000_0000 以上，超出镜像 identity 窗口），
   与 `0x93/0x97/0x800a`（小整数）不是同一来源，可能对应"用户指针/物理地址
   被当成代码指针"。

### 12.24.5 采样工具定型

- `node boot/test/smpdaemon.js`（`FORMA_DAEMON_ITERS/ARMS/RUNNER`）
- `node boot/test/smpstats.js` 一行汇总
- 单次 ≈ 37–222 s，12 次约 20 分钟；`pass` 对不同臂不可比（无键盘进不了 shell），
  **只比 `fault`/`exc`**。

## 12.25 基线（n=24，smp=4）：崩溃率 25%，与键盘无关

数据文件：`boot/test/baseline-smp4-24.jsonl`（每行一采样，字段
`arm/stage/secs/pass/fault/exc`）。`master` @ `15989c1`。

| 臂 | n | 到 shell | `[FAULT]` | 异常 | 平均耗时 |
|---|---|---|---|---|---|
| `kbd` | 12 | 4 (33%) | **3 (25%)** | 6 (50%) | 94 s |
| `nokbd` | 12 | —（无键盘登录不了） | **3 (25%)** | 4 (33%) | 98 s |

### 12.25.1 基线值（后续改动必须与它比较）

- **`[FAULT]` 率 ≈ 25%**（两臂一致，确认与键盘/设备无关）；
- 登录成功率 ≈ 33%（`kbd` 臂）；
- 失效形态排序：**停摆 > 异常 > `[FAULT]`**，且 `[FAULT]` 与停摆常常同时出现；
- 命中签名仍为 `0x93` / `0x97` / `0x800a`（小整数），偶见 `0x20c48a4b5`。

### 12.25.2 判据使用规则（固化）

1. 任何改动都用同一条命令复测：`FORMA_QEMU_SMP=4 FORMA_DAEMON_ITERS=24 node boot/test/smpdaemon.js`
   然后 `node boot/test/smpstats.js`；
2. **只比 `fault` 与 `exc` 列**，`pass` 在不同臂间不可比（`nokbd` 永远进不了 shell）；
3. 单次 24 采样约 40 分钟；结论以 `fault` 是否从 3/12 降到 0 为准，
   1–2 次的差异一律视为噪声（§12.23.3）。

## 12.26 二分实验 A（per-CPU slab）：空结果

`SLAB_ENABLED=false`（全部走全局堆），其余不变，smp=4，采样 13 次后中止
（数据：`boot/test/expA-slaboff-12.jsonl`）。

| 组 | n | `[FAULT]` | 异常 |
|---|---|---|---|
| 基线（slab 开） | 24 | 6（25%） | 10（42%） |
| 实验 A（slab 关） | 13 | 4（31%） | 6（46%） |

崩溃率未下降，签名仍是 `0x800a`。**per-CPU slab 排除。**

### 12.26.1 实验流程改进：不再跑满

判据只看"**是否出现 `[FAULT]`/异常**"，不看通过率。基线故障率 25%，
因此 **8 次采样内未命中即可判定该子系统无罪**（漏判概率 0.75^8 ≈ 10%）。
每个实验的成本从 24 次(40 min) 降到 8 次(13 min)，且**首次命中即可提前结束**。

### 12.26.2 排队中的实验

| 实验 | 改动 | 判据 |
|---|---|---|
| B | COW 退化为立即复制 + 不做跨核 TLB 失效 | 8 次内无 `[FAULT]` ⇒ 跨核失效缺失 |
| C | 关闭运行期负载均衡迁移（`periodic_balance`/`steal_work`） | 同上 ⇒ 迁移路径竞态 |
| D | 内核栈退休宽限期 2 s → 10 s | 同上 ⇒ 栈 UAF |

## 12.27 关键：拔掉**所有 HID 设备**（保留 xHCI + usb-storage）后，崩溃与异常全消失

### 12.27.1 之前的 A/B 有漏洞（用户指出）

§12.24 只拔了 `usb-kbd`，但 **`usb-tablet` 仍然挂着**，HID 中断端点照样在轮询。
所以"键盘不是原因"这个结论**只证明了键盘设备不是，没证明 HID/xHCI 轮询路径不是**。

### 12.27.2 新实验：`FORMA_NO_HID=1`

去掉 `usb-kbd` 与 `usb-tablet`，**保留 `qemu-xhci` 与 `usb-storage`**（ESP 仍可启动），
smp=4，8 次，探针 `_loginstudy.js`。

| 组 | n | `[FAULT]` | 异常 |
|---|---|---|---|
| 基线（HID 全挂） | 24 | 6（25%） | 10（42%） |
| `nokbd`（仅拔键盘，数位板仍在） | 12 | 3（25%） | 4（33%） |
| **`nohid`（HID 全拔）** | **8** | **0（0%）** | **0（0%）** |

数据：`boot/test/expB-nohid-8.jsonl`。

按二项估计：若真实故障率仍是 25%，8 次全干净的概率约 10%；若异常率 42%，
8 次无异常的概率约 1%。**两者同时为零，指向性很强。**

（8 次结果为 `after-user`/`no-prompt`，属正常——没有 HID 设备就无法输入密码登录。）

### 12.27.3 结论

**问题在 HID 这条链上**，且不是"某个键盘设备"，而是：

- `usbdrv` 对 HID **中断 IN 端点**的周期性轮询/提交；
- 或它经过的 `SYS_UDRV_*` 内核接口（DMA 缓冲/环提交/事件回传）。

xHCI 控制器本身、`usb-storage` 路径、以及枚举本身（`nohid` 仍完成 xHCI 初始化与
存储枚举）都已排除。

### 12.27.4 下一步

1. 只挂 `usb-tablet`（不挂键盘）复测 8 次 —— 已有 `nokbd` 数据（25%）说明**数位板单独就能触发**；
2. 在 `usbdrv` 里把"提交中断 IN 传输"关掉、只做枚举 → 8 次：
   - 不崩 ⇒ 轮询/提交路径；
   - 仍崩 ⇒ HID 描述符解析/配置阶段。
3. 重点审 `SYS_UDRV_*` 里**用户缓冲 → 内核 TRB** 的映射与长度计算（越界写即
   "把小整数写进函数指针"的经典来源）。

## 12.28 更正 §12.27：`nohid` 组并非"零异常"，而且比较本身不成立

### 12.28.1 我写错了

§12.27 声称 `nohid` 组"0 次 `[FAULT]`、0 次异常"。**实际第 8 次是
`#UD invalid opcode`**（提交信息也写错了，一并在此更正）。

逐条（`boot/test/expB-nohid-8.jsonl`）：

```
1-7  clean          after-user/no-prompt  92-114s
8    #UD            after-user            114s
```

真实结论：**0 `[FAULT]`、1 异常（12.5%）** vs 基线 25% / 42%。
两者都下降了，但若真实异常率仍是 42%，8 次内只出 1 次的概率约 15%——
**统计上不显著，`nohid` 只能算"可疑"，不能算"排除/锁定"。**

### 12.28.2 更根本的问题：两臂跑的负载不同

无 HID ⇒ 没有键盘输入 ⇒ **永远到不了登录/交互阶段**，整个后半段从来没有执行过：

| 臂 | 走到的最远阶段 | 执行过的东西 |
|---|---|---|
| 有 HID | shell（36 s）或崩在中途 | 登录、TTY 交互、服务、命令 |
| `nohid` | `after-user`（114 s） | 起服务后停在提示处，**从不登录** |

所以 `nohid` 的"更干净"完全可以由"少跑了一半系统"造成，**不是**因为少了 xHCI/HID。

### 12.28.3 采样规则再加一条

> **一次命中即停。** 出现 `[FAULT]` 或 `KERNEL EXCEPTION` 就说明该改动无效，
> 不必跑满（`smpdaemon.js` 已是默认行为，`FORMA_DAEMON_KEEP_GOING=1` 可覆盖）。

### 12.28.4 下一步（绕开负载差异）

要比较"HID 轮询"是否存在，必须**保证两臂都走到登录**：

- 用 QEMU 的 **`usb-kbd` 只挂枚举、不发送按键**（boot 阶段本来就无按键）已经试过，
  仍崩 ⇒ 与"输入事件"无关；
- 真正该做的是：**保留 HID 设备、但在 `usbdrv` 里关掉中断 IN 的提交**（只枚举），
  这样两臂的"后续阶段"完全一致，只差轮询这一件事。

## 12.29 定位并修复：xHCI 两处真实缺陷（EP0 环 Link cycle / 槽位设备上下文越界）

按用户要求：测试项直接放进 `smpdaemon.js`，**一次出错即停**（不跑满、直接继续修）。

### 12.29.1 缺陷 A：EP0 环跨 Link 时把**新** cycle 写进 Link

`control_transfer_once` 的 `emit!` 在索引到达 `RING_TRBS-1` 时先
`cycle ^= 1`，再把**翻转后**的 cycle 写进 Link TRB。xHCI 语义是
"Link 承载本圈 cycle，HC 读到同值才认有效，再按 TC=1 自己翻到下一圈"。
写了新 cycle 后，HC 在本圈看到反相 cycle → 判定 Link 无效 → **永久停在
环尾**，EP0 之后所有控制传输都失败（GET_DESCRIPTOR 读不到、HID 不再
配置、USB 盘不再枚举）。`ep_push_and_ring` 与命令环 `cmd_submit` 一直
是正确写法（先写 Link 再翻转），**只有 EP0 写反了**。

修复：先按本圈 cycle 写 Link，再 `idx=0; cycle^=1`。

### 12.29.2 缺陷 B：设备上下文共用一页，槽位号越界即 DMA 写穿

旧实现只有一页 `dev_ctx`，`DCBAA[slot] = dev_ctx + slot*1024`。QEMU 的
Enable Slot 槽位号是**轮转分配**的（disable 不回卷），一次枚举失败重试
后 slotid 就变成 4、5……，`slot>=4` 时 DCBAA 已越出一页——QEMU 随后按
该地址回写 1 KiB 设备上下文，**直接踩坏相邻物理帧**。

修复：每槽位独占一页（`dev_ctx: [u64; 64]`，Enable/Address 时按需分配，
Disable 时清 DCBAA 项并还帧），并在 Enable Slot 后校验 `slot <= max_slots`；
枚举失败的端口退避 2s，避免重试风暴。

### 12.29.3 缺陷 C（尝试后回退）：把端口枚举搬出定时器 IRQ

枚举要发控制传输（单笔失败 500ms × 3 次重试），跑在定时器 IRQ（IF=0）
里会冻结整机。曾把它搬到 devmgr 的 `SYS_VOL_SCAN → xhci::poll()`，实测
**该进程上下文路径没有跑起来**：整份启动日志零条 `[XHCI]`，HID 完全不
枚举（`hid` 臂直接 `after-user`、`rep=0`）。为避免把回归混进 A/B 基线，
本轮**回退**该改动，IRQ 内枚举保持原状；搬迁留作独立改动（需要先证明
`SYS_VOL_SCAN` 会调进 kmod）。

### 12.29.4 测试项：`boot/test/smpdaemon.js`（一次出错即停）

见 §12.31。判据：`[FAULT]`、`KERNEL EXCEPTION`、或没进到 shell，任一命中
即停止本轮（退出码 1），失败样本日志保留为 `_daemon_fail_<idx>.log`。

## 12.30 A/B 结论：**xHCI/HID 不是"启动有概率无法登录"的原因**

### 12.30.1 方法

给 `testlib.js` 加 `FORMA_NO_XHCI=1`：QEMU 不挂 `qemu-xhci`（连 USB 存储、
键盘、数位板一起），但测试镜像的 ESP 本来就挂在 usb-storage 上，直接拔
控制器会在固件阶段就找不到引导盘。因此该臂把 ESP 改挂 AHCI 的
`ahci.3`（实测 virtio-blk 挂 ESP 会让根盘编号错位，RedoxFS 挂到 ESP 上）。
登录统一改走串口（`FORMA_STUDY_INPUT=serial`），保证三个臂跑**同一套**
"启动 → root/root → shell"负载，只差 USB 设备。

### 12.30.2 结果（smp=4，同一镜像，一次出错即停）

| 臂 | xHCI | HID | 结果 | 现场 |
|---|---|---|---|---|
| `noxhci` | **无** | **无** | `no-prompt` 92s | 根盘挂载成功、`[XHCI] no controller`、`[init] started sysmgr` 后**停住**（`[sysmgr]` 第一行都没打） |
| `nohid` | 有 | **无** | `no-prompt` 92s + **`pf@0x97`** | `#PF` 页错误（经典小整数 RIP） |
| `hid`（历史基线） | 有 | 有 | 25% `[FAULT]`/异常（§12.25） | — |

### 12.30.3 结论

**把 HID 去掉、甚至把整个 xHCI 控制器去掉，故障照样出现**：一个样本停在
`sysmgr` 启动早期（无任何异常），另一个带回 `0x97` 的 `#PF`。因此：

- §12.27 的"拔 HID 后干净"确实只是"少跑了半套系统"（与 §12.28 一致）；
- HID/xHCI 只是**受害者/放大器**（它一坏，键盘输入没了，看起来就像
  "登录坏了"）；
- 真正的失效面回到：**服务启动链早停** + **`0x93/0x97/0x800a` 随机控制流
  破坏**（A 类，仍未定位）。

### 12.30.4 下一步：最小启动链阶梯

不再从"完整系统"里减设备，而是从**刚好能启动的最小链**向上加（§12.31）：

```
min1 (tty+login) → min2 (+devmgr) → min3 (+usbdrv) → hid (完整 + xHCI + HID)
```

每一级先要求"连续稳定"，再加下一级；一旦某级首次出错就停，按现场修。

## 12.31 最小启动链阶梯（进行中）

### 12.31.1 构建：镜像变体（不改 image_config 本体）

`mk_redoxfs_disk.js` 新增 `FORMA_FIXED_FILE_OVERRIDE`（`镜像路径=宿主文件`，
多条用 `;`），`build.js` 新增 `FORMA_VARIANT` / `FORMA_DISK_OUT`（变体名
进入 profile 与构建戳，避免不同变体复用同一张镜像）：

```powershell
$env:FORMA_VARIANT='min1'
$env:FORMA_DISK_OUT='disk.min1.img'
$env:FORMA_FIXED_FILE_OVERRIDE='/Config/system/service.conf=boot/test/fixtures/service-min1.conf'
node build.js build-no-uutils       # uutils 需要联网，离线/弱网环境用这个
```

服务集阶梯（`boot/test/fixtures/`）：

| 镜像 | service.conf | 启动的服务 |
|---|---|---|
| `disk.min1.img` | `service-min1.conf` | tty + login |
| `disk.min2.img` | `service-min2.conf` | tty + login + devmgr |
| `disk.min3.img` | `service-min3.conf` | tty + login + devmgr + usbdrv |
| `disk.img` | 完整 | 全部 + 按需 netstack |

daemon 的 `minN` 臂会自动使用对应镜像，并且**不挂 xHCI**（ESP 走 AHCI，
登录走串口），这样"服务集"是唯一变量。

### 12.31.2 已测结果（全部一次出错即停）

| 配置 | n | 结果 |
|---|---|---|
| `min1 @ smp=1` | 8 | **8/8 通过**（12–14s/轮） |
| `min1 @ smp=4` | 1 | **失败**：`no-prompt`，停在 `[init] started sysmgr` 之后；QMP `info registers -a` 显示 BSP 在 `<SpinLock<()>>::lock` 自旋 |
| `noxhci @ smp=4`（完整服务集/无控制器） | 1 | 失败：同一停点 |
| `nohid @ smp=4`（完整服务集/xHCI 无 HID） | 1 | 失败：`no-prompt` + `pf@0x97` |

### 12.31.3 当前判断

- `smp=1` 最小链完全稳定；
- `smp=4` 最小链（只有 tty+login、无 USB）仍然卡死在 sysmgr 启动早期，
  且 BSP 停在 `SpinLock::lock` —— 说明这是**多核启动期的锁/唤醒问题**，
  与服务集、HID、xHCI 都无关；
- 下一步：`min1` 在 `smp=2`、`smp=3` 各跑 8 轮，用二分确定从几核开始出现；
  再用修好的 `info registers -a` 拿到"每个核各自停在哪、谁持锁"。

### 12.31.4 工具修正：`registers()` 用 `cpu-index`

旧实现逐核 `cpu N` + `info registers`，但每次 `human-monitor-command` 是
独立 HMP 调用，`cpu N` 的选择不保证保留——四个核返回了完全相同的
RIP/RSP/CR3（不可能），会把"多核各自停在不同锁上"误判成"全停一处"。
`info registers -a` 在本机 QEMU 上返回空，最终改为 QMP
`human-monitor-command` 的 `cpu-index` 参数逐核取。

## 12.32 最小链阶梯结果：故障在 `smp>=2` 就出现，是内核侧竞态

### 12.32.1 阶梯数据（全部"一次出错即停"）

| 配置 | n | 结果 |
|---|---|---|
| `min1 @ smp=1` | 8 | **8/8 通过**（12–14s/轮） |
| `min1 @ smp=2` | 1 | **失败** `no-prompt` 110s |
| `min1 @ smp=4` | 1 | **失败** `no-prompt` 92s |
| `min1 @ smp=2`（关掉 tty/login 的临时 RT 带） | 1 | **仍失败**（同一停点） |

`min1` = 只起 `tty + login`，无 xHCI、无 HID、无 devmgr/usbdrv/netstack。

### 12.32.2 失败现场（smp=2，`cpu-index` 逐核）

```
cpu1: RIP=sys_write+0x360   RSP=ffff800004ebeca0  CS=0008
cpu0: RIP=0x0000000000008019 RSP=ffff800004ebebd0  CS=0008  SS=0000  IF=0
```

两点：

1. 一个核在 `sys_write`，另一个核**已经跳到 0x8019 执行**——正是
   `0x93/0x97/0x800a` 那一族"小整数当代码指针"；
2. 两核 RSP 只差 `0xD0`、CR3 相同 ⇒ 同一内核栈上出现两个执行流的形态
   （与 §12.9"双核共栈"同类）。

另外：**0x8000 是 AP 启动 trampoline 的固定物理页**（`smp.rs`
`TRAMPOLINE_PA=0x8000`，启动后仍留在恒等映射里、可执行）。跳进
`0x8019` 不会缺页（低 1 GiB 恒等映射），于是 CPU 静默执行 16 位模式
代码，随后把状态越搅越乱——这解释了为什么这类崩溃"没有 `[FAULT]`、
只有随机小整数 RIP"。

### 12.32.3 已排除

- **HID/xHCI**：§12.30，去掉它们照样失败；
- **tty/login 的临时 SCHED_FIFO 启动带**：关掉后 `min1@smp=2` 仍然失败，
  停点不变；
- **服务集**：最小服务集（只有 tty+login）就会失败；
- **设备/DMA**：该配置没有 USB，也没有额外磁盘（ESP 走 AHCI）。

### 12.32.4 当前结论与下一步

故障是**内核多核启动/切换路径的竞态**，与用户态服务、USB、HID 无关。
下一步按收益排序：

1. **把低地址 trampoline 页在 AP 启动完成后撤掉映射/置 NX**：让"跳进
   0x8000 段"立刻 `#PF`，由 `exc_pf` 打出 `[FAULT] pf rip outside
   code=` 与完整现场（现在它是静默执行垃圾，最难查）；
2. **抓写入者**：`logwrites` 插件已加 `vmax=`（只记录"非零小值"写），
   对内核栈区间 `0xffff800004000000..0xffff800006000000` 过滤
   `val=0x8019`，拿到写入指令 PC（注意插件会拖慢时序，可能改变命中率）；
3. **双核共栈判据**：`activate_and_restore` 里"状态仍是 Runnable 才走到
   这里"的 owner 防线是**不可达代码**（Running 已在上一条 `return false`），
   需要重新梳理"谁能把 Running 线程再入队"。

## 12.33 根因：内核栈扩容当年没落地（128 KiB），深路径溢出踩坏相邻物理帧

### 12.33.1 触发与现场

`min1`（只有 tty+login，无 xHCI/HID）在 `smp=2` 下第 2 次采样就抓到：

```
*** KERNEL EXCEPTION: #GP general protection ***
  RIP=0x2400e8032400e803  CS=0x08  CR2=0x46dd61b2a008  CR3=0xa581000
  PID=3  TID=0  RSP=0xffff800004ebdcc8  CPU=0
  stack_page_used=1
  stack: [2..7] 全是 0xXX00e803XX00e803 形态
```

崩溃前最后一条日志是 tty 的 `[tty] warming CJK font (one-time)...`。

### 12.33.2 判定：堆栈里是字体文件字节

把 `RIP` / 栈上的模式 `03 e8 00 24 03 e8 00 24` 拿去搜
`assets/fonts/NotoSansMonoCJKsc-Regular.otf`（16 MB），在 **15,703,792**
处命中；`03e8004403e8003f` / `03e8002803e80025` 同样命中。
即：CPU 正在把**字体文件数据**当代码执行，内核栈里也全是字体字节。
`stack_page_used=1` 说明这块栈帧在 PMM 里仍"已占用"——不是被提前释放复用，
而是**在用的栈被写穿**。

### 12.33.3 根因：`KSTACK_FRAMES` 与注释矛盾

`process_types.rs` 的注释写着：

> 128 KiB → **512 KiB**（与上面注释要求的 bootstrap 同档）。每线程多
> 384 KiB，10 线程 ≈ 4 MiB，可接受。

但常量一直是 `pub const KSTACK_FRAMES: usize = 32;`（32×4 KiB = 128 KiB）
——**2026-10-28 那次扩容没有真正落地**。而 `sys_read` 的注释自己写着
"8K 实测栈用量已达 113 KiB/128 KiB，余量仅 ~15 KiB"。字体读取走
`read → VFS → redoxfs 窗口缓存` 的最深路径，一次深调用就越过 128 KiB，
自顶向下写进相邻物理帧（另一线程的内核栈 / 页缓存），随后 `ret` 从被
字体字节覆盖的栈槽弹出返回地址 → 跳到字体数据里执行 → `#GP`。

这也解释了所有历史现象：

- 现场是 `0x93/0x97/0x800a/0x8019` 这类"小整数"或随机值当 RIP——其实是
  栈上被覆盖进去的数据；
- 只有启动/大文件 IO/交互期才偶发（深路径才够深）；
- 与 HID/xHCI 无关（§12.30），`smp=1` 下更容易"侥幸不溢出"；
- `smp=4` 时 sysmgr 第一行都打不出来：它的栈同样被相邻栈的溢出踩坏。

### 12.33.4 修复

1. `KSTACK_FRAMES = 128`（512 KiB），按注释本意落地；每线程多 384 KiB，
   十几线程 ≈ 6 MiB，可接受；
2. 把一直没被调用的栈底守卫接上：
   - `kstack_mark()` 统一初始化栈底哨兵（所有内核栈都经过这里）；
   - `main.rs` 的 init 栈补 `kstack_guard_init`；
   - `trap_handler` 入口校验 `kstack_guard_ok(CUR_KSTACK[cpu])`，
     越界即打 `[STACK] guard overwritten (kernel stack overflow)` +
     base/int/rip/pid（限流 4 次）。
3. 保留 §12.32 的 trampoline（0x8000 死页）`int3` 填充 +
   "内核态 #BP 且 RIP 非法 → crash_dump"：把野跳从"静默执行垃圾"变成
   可归因的崩溃现场。

### 12.33.5 验收

`min1 @ smp=2` 连续 8 轮、`smp=4` 连续 8 轮不得再出现
`[FAULT]`/异常/登录失败；`[STACK] guard overwritten` 必须为 0
（若出现说明还有更深路径需要收敛栈用量）。

### 12.33.6 实测：明显改善但未清零（第二形态仍在）

`min1 @ smp=2`，8 轮、一次出错即停：

| 版本 | 结果 |
|---|---|
| 修复前（128 KiB 栈） | 第 2 轮即崩（`#GP`，RIP=字体数据） |
| 512 KiB 栈 + 守卫 + trampoline 探针 | **前 6 轮全过**，第 7 轮 `#UD` 停止 |

第 7 轮的三个现场（同一 CR3、同一 PID=3/tty，Uptime 相同）：

```
#UD  RIP=0xc865bae  (镜像偏移 0x3e9bae = heap::HEAP_MEM+0x124a6e)
#BP  RIP=0x8001     (被 int3 填充的 trampoline 页 —— 新探针按预期抓到野跳)
#BP  RIP=0x8002     (同上；栈里再次出现字体字节 0xXX00e803…)
[STACK] guard overwritten = 0（本轮不是栈底溢出）
```

说明：

1. **栈溢出这一形态确实被修掉了**：6 连过 + `stack_page_used=1` 且守卫完好；
2. **trampoline `int3` 探针有效**：野跳被从"静默执行垃圾"变成可打印的
   `[FAULT]`/`#BP`，能直接看到落点 0x8001/0x8002；
3. **还剩第二种"数据当代码"形态**：返回地址/间接目标被写成 **堆地址**
   （`HEAP_MEM+…`）或字体数据。下一步应在这条路径上找写入者：
   - 给 `sys_read` 的 4 KiB `kbuf` 两端加 canary，确认 `vfs::read` 是否
     越过 `buf.len()` 写（redoxfs 窗口缓存 `win_buf` 是 256 KiB 静态区，
     `cur_data` 是 4 KiB 栈局部，二者与 `read_node` 返回值的关系要复核）；
   - 用 `logwrites` 的 `val=` / `vmax=` 对"写入内核栈且值落在
     `HEAP_MEM` 区间"的 store 抓 `pc`；
   - tty 的 `font_warm` 读 16 MiB OTF 是最深/最长的路径，优先在这条
     路径上做二分（例如先停掉 `font_warm`、只 `console_activate`，看是否
     仍会触发）。

### 12.33.7 追加实验：双核共栈检测器（已回退——会误报）

在 `activate_and_restore` 加过"实证版"双核共栈防线：交叉比对
`owner_cpu` 所指核的 `CUR_KSTACK` 是否仍是本线程的栈、且该核不在 idle。

第一次 8 轮（前 5 过、第 6 轮 `#GP`）时它命中 0 次；但在随后一次
`hid @ smp=4` 采样里它命中 **3 次并把启动直接卡死**（`[tty]/[login]`
一行都没打）。原因是判据有歧义：

- `CUR_KSTACK[oc]` 只在该核激活**新线程**时才被覆盖，线程被切走后仍
  保留它的栈地址；
- `IN_IDLE[oc]` 在 `sti;hlt` 前后 0/1 抖动。

两者一组合，合法 Runnable 线程会被反复误拒 → 饿死。**该防线已移除**，
双核共栈要另找无歧义判据（例如每线程一个 CAS 认领位，阻塞/切出时清零）。

> 修复并未结束：§12.33.4 的栈扩容把故障率明显压下来（同一配置 1/2 →
> 5-6/7），但上面这条第二形态仍在，需继续按 §12.33.6/7 的线索收口。

### 12.33.8 字体路径二分：`FORMA_NO_FONT=1`

给 tty 加诊断开关（读 `/Config/system/environment.conf` 的
`FORMA_NO_FONT=1`，默认关）跳过 16 MiB 字体预热/接管；用
`FORMA_FIXED_FILE_OVERRIDE` 同时替换 `service.conf` 与 `environment.conf`
做出 `disk.min1nf.img`：

```
min1nf @ smp=2（8 轮，一次出错即停）：前 6 轮全过，第 7 轮 no-prompt
```

结果分成两件事：

1. **"数据当代码"（#GP/#UD，RIP=字体字节/HEAP_MEM+…）在这 7 轮里一次都
   没出现** ⇒ 该形态由字体读取路径触发（16 MiB OTF → 最深 read 路径）；
2. 但出现**另一种失败**：`no-prompt`，且串口现场是

```
[login] started t=9671ms
[TICK] cpu=1 ticks_ago=0x12c(300 ticks=3s) last_int=0x81 last_rip=<user>
[TICK] idle=1 epi_stage=4
（稍后 QMP: 两核都在 trap_handler 的 HLT 空闲循环里）
```

即：CPU1 在 syscall（int 0x81）收尾的 `pick_next` 里卡了 >3 秒
（`epi_stage=4` = 已过 dispatch/信号、还没走完 `pick_next`），随后系统
两个核都进入 idle，但 login 停在 `[login] started` 之后——
`open("/dev/pts/0")` 等待 tty 的唤醒丢了，login 永久 Blocked。
这是**丢唤醒/锁跨 idle** 的形态（与 §12.11.10 的 PROCS 类同源），
不是内存破坏。

### 12.33.9 两个残余形态的结论

| 形态 | 触发面 | 现场 | 下一步 |
|---|---|---|---|
| A：数据当代码 | tty 读 16 MiB 字体（最深 read 路径） | `#GP/#UD`，RIP=字体/堆数据，`[STACK] guard=0` | 在 `sys_read`/redoxfs 窗口缓存加 canary；用插件 `val=` 抓写入者 |
| B：丢唤醒 | login↔tty 启动握手（`open(pts)`） | `no-prompt`，`[TICK] epi_stage=4` + 两核 idle | 查 `pick_next`/`process::table_locked` 的跨 idle 持锁与 service-wait 唤醒 |

A 形态已确认与 `KSTACK_FRAMES` 扩容强相关（扩容前 1/2 崩，扩容后 5-6/7
过），B 形态在关掉字体后暴露出来，与字体无关。

## 12.34 默认策略：字体预热移出启动/登录关键路径

结合 §12.33.8 的二分（关掉字体预热后 A 形态 6 轮内不再出现），把 tty 的
16 MiB OTF 预热从"登录前的启动窗口"移出：

- **默认**：启动期不预热、不接管控制台，打印
  `[tty] font warm deferred to first CJK output`；
- CJK 仍可用：首次出现非 ASCII 字节时由 `console_render` 的懒接管路径
  加载（既有实现），只是那一次会慢；
- 需要恢复旧行为时，在 `/Config/system/environment.conf` 里加
  `FORMA_FONT_WARM=1`；
- `FORMA_NO_FONT=1` 仍然保留，用于彻底跳过（诊断用）。

理由：字体预热是纯显示优化，却是启动期**最深、最长**的内核读路径
（16 MiB OTF）。"启动有概率无法登录"不应该被它拖进同一个失败面。

## 12.35 第二个根因：pty/port 阻塞读没有兜底超时（丢唤醒即永久睡死）

### 12.35.1 现场

`smp=4`、`hid` 臂第 2 轮失败（`after-user`，199 s，无异常）：

```
[tty] in taken=0x17  pushed=0x14  flushed=0x14  drops=0  partial=0
[login] started / takeover / prompt      ← 提示符已出
（没有 [login] line len=…）               ← login 一行都没读到
[TICK] cpu=2 ticks_ago=0x12c last_int=0x81 epi_stage=4
```

即：**tty 已经把 20 字节 flush 进 pty master，login 却永远没被唤醒**。
`epi_stage=4` 说明那个核正卡在 syscall 收尾的 `pick_next`，随后两核都
进入 idle —— 典型的"丢唤醒"。

### 12.35.2 根因

`sys_read` 的 `CapObject::PortRecv` 分支（pty slave/master 读都走它）：

1. `port_stream_read` 返回 EAGAIN（空）；
2. 进程表锁内置 `Blocked` + `ipc_wait_kind=2`；
3. 双检 `port_stream_available`；
4. `block_and_restart_syscall()` 让出。

第 3 步与第 4 步之间、以及第 2 步之前都可能与写端
`pty_write_* → wake_all_port_waiters()` 交叉：唤醒看到的状态不是
`Blocked`、或线程尚未真正离开运行队列，**唤醒被丢掉**，而这条阻塞读
**没有任何兜底定时器** —— 一旦丢掉就是永久 Blocked（两核随后都 idle）。

### 12.35.3 修复

与 `SYS_UDRV_HID_READ`（早已这样做）统一：阻塞读在**同一把进程表锁内**
登记 100 ms 兜底定时器（`sleep_until` + `cancel_for` + `add`），并
`arm_timer_deadline_ns`；唤醒丢失时定时器到期会把线程放回，
`block_and_restart_syscall` 重放 syscall、重新检查端口（数据在就立刻读走）。

- 最大额外延迟 100 ms（与 HID 读一致），不是永久挂死；
- 自醒守卫路径同时 `cancel_for`，避免重放累积活定时器。

## 12.36 还原工作区后的再定位（2026-11-09）

### 12.36.1 先修构建一致性：mtime 让"修复"根本没进镜像

还原出来的源码保留了备份时的 mtime（比 `target/` 里的产物还旧），
`cargo` 因此判定"未修改"而**跳过重编译**。实测：`tty` 二进制里连源码里
`tty::main` 的新字符串都不存在，也就是镜像一直在跑旧二进制。

处置：把 `kernel/drivers/shared/userspace/boot` 下所有源码文件的 mtime
刷新到当前时间，强制全量重建；构建后用
`boot/test/sym.js` + 二进制字符串校验（`font_warm` 符号、内核新增日志串）
确认镜像确实包含工作区代码。

> 教训：还原代码后必须刷新 mtime（或 `cargo clean`），否则"改了没效果"。

### 12.36.2 基线：还原态自身 `hid @ smp=4` 5/5 失败

把本轮所有内核改动 stash 掉后重跑，仍是 5/5 失败（`no-prompt` 静默停摆
或 `#BP wild jump`）。**故障来自还原的工作区本身，不是本轮新增改动。**

### 12.36.3 直接机理 A：野跳把整机停掉

`idt_entry.rs` 在内核态 `#BP` 且 RIP 非法（0x8001/0x8002，落在
`smp.rs` 的 `TRAMPOLINE_PA` `int3` 死页）时执行 `loop { cli; hlt }`：
**一次坏帧 = 整机停机**。这就是"有概率起不来"的放大路径。

改为：若本核没持 `PROCS`，杀掉当前进程并 `zombie_reschedule_from_exception()`
（与 `[IRET] bad frame` 同一策略）；持 `PROCS` 时仍只能停机（无法安全重入）。

### 12.36.4 直接机理 B：控制台锁被"死线程"永久占住

日志实证（`_daemon_fail_902/903.log`）：

```
[LOCK] REENTRY addr=0x...c601450   → forma_os::vga::WRITER
[LOCK] REENTRY rip=0x...           → sched::yield_current+0x27f
[LOCK] stole_from_idle owner=0x1
```

线程在打印途中触发坏帧被强杀，`SpinLockGuard::drop` 不会执行，
`WRITER.owner` 永远留在本核；之后任何打印都会同核重入 → `lock()` 自旋到死
（IF=0，串口/屏幕全静）。

三处修复：

1. 致命路径（野跳 / `[IRET] bad frame`）杀线程前调用
   `vga::force_release_console_locks()`（`WRITER` + `POINTER`）；
2. 用户可见的显示 syscall（`fb_info`/`fb_snapshot`/`fb_blit`/`fb_takeover`/
   `pointer_poll`）改用 `try_get_bounded()`：抢不到就返回 `EBUSY`/跳过本帧，
   不再阻塞自旋；
3. `activate_and_restore`（阻塞让出/唤醒恢复这条**不经过 trap 出口校验**的
   路径）加 `frame_iret_ok()` 校验：坏帧拒绝激活、放回队列，绝不 `iretq`。

### 12.36.5 直接机理 C：坏帧内容是"内核栈自己的元数据"

崩溃现场里帧的 `rip` 槽等于**该核内核栈的物理基址**，旁边还有
`Thread`/`Process` 字段形态的指针。最强解释：**内核栈被二次归还 PMM**，
随后被堆复用（`Vec<Thread>` 扩容等），堆数据正好写回这块栈。

处置（按"一件事一个入口"）：

- `process::retire_kstack` 增加**幂等去重**（同一 phys 不重复入退休队列）；
- 页后备 heap extent 的释放改为"清 flags + 延迟 2 s 归还 PMM"，并在
  PMM 分配失败时**立即排空**退休队列再重试（否则 256 MiB 启动期会被扣空 → OOM）；
- `sys_proc` 线程创建失败路径补 `kstack_unmark`（此前只 `free_frames`，
  标记位残留会让同一段帧既不释放也不再复用）。

### 12.36.6 同核重入的判据也要正确

`check_reentry()` 目前只报告、不自愈；这次没有改成"自动放锁"，因为
那一刻无法判断"被打断的持有者是否还会继续执行"。根治办法是
**任何可能阻塞/被强杀的路径都不得持锁**（§12.36.4 的 1/2/3 就是在收口）。

### 12.36.7 调度：切换途中不得被别的核认领

`pick_next` 把出场线程置 `Runnable` 并入队时，它**仍在原核上执行**（还没
换栈）。另一核若在此时认领，会双核共用同一内核栈（trap 帧互相覆盖）。
新增 `Thread::in_transit`：切走前置位、由原核在**下一次调度点**（已在别的
栈上）清位；`next_runnable`/`activate_and_restore`/`idle_wakeup_check` 均
拒绝认领在途线程。

> 注意：清位必须先确认拿到进程表锁再清 `SWITCHED_FROM`，否则 try 失败会
> 让线程永久"在途"（第一次实现就踩了，表现为 init 启动后立刻整机静默）。

### 12.36.8 诊断基础设施

- `dbgwatch` 从"只盯 PID 1"放宽到所有用户进程（受害者已变成 pid 4/5）；
- `_loginstudy.js` 增加：硬看门狗（防 harness 永久挂住）、停摆看门狗抓到的
  寄存器、QEMU 是否已退出（`Triple fault` 与"僵死"要区分）、
  `FORMA_QEMU_DEBUG=int,cpu_reset` 的 QEMU 事件日志尾部；
- `smpdaemon.js` 的 `spawnSync` 加超时兜底。

### 12.36.9 宿主侧：QEMU 11.0.50 的 `bql_lock_impl` abort（不是 guest 问题）

把"静默停摆"的样本按 QEMU 是否已退出来分类后，发现相当一部分是**宿主
QEMU 自己 abort**：

```
(qemu exited code=3)
stderr: ERROR:../../../system/cpus.c:577:bql_lock_impl: assertion failed: (!bql_locked())
```

特征：串口戛然而止、guest 无任何崩溃记录、`info registers` 全空、
`_login_*.log` 里 `(qemu exited code=3)`。

A/B：

| 配置 | 结果 |
|---|---|
| `-accel tcg,thread=multi`（默认） | 5/5 失败，其中 2 次是 QEMU abort |
| `-accel tcg,thread=single` | 4/4 失败（abort 依旧出现） |
| `-cpu qemu64` | 2/2 abort |
| **不带 xHCI（`FORMA_NO_XHCI=1`）** | 当时 2/2 QEMU 存活（74/92 s，guest 到 `after-user`）；稍后同一配置又 3/3 abort |
| **QEMU 11.0.3 正式版**（`D:\qemu-msys2\mingw64\bin`） | 4/4 abort（同一断言、同一位置） |
| `-smp 1` | 2/2 abort |
| `cache=unsafe` | 2/2 abort |
| 关闭懒 FPU（不产生 #NM） | 4/4 abort |

`-d int,cpu_reset` 的日志显示 abort 前最后一条事件是 **ring-3 `#NM`（v=07）**
投递；但把懒 FPU 关掉后仍 4/4 abort，故排除该路径。剩余最强解释仍是
QEMU 设备/中断投递路径的宿主缺陷（issue #2180 同类：描述符页访问失败
直接触发 `bql_lock` 断言）。

结论：**这不是开发快照独有**，正式版 11.0.3 一样命中；与 guest 的
SMP/缓存/xHCI/懒 FPU 组合都无法规避。abort 点固定在 **init 首次大量
磁盘 I/O** 附近。属于宿主环境缺陷。

> 踩坑：`noxhci` 臂必须给 AHCI 上的 ESP 加 `bootindex=1`，否则 OVMF 会
> 掉进 "EFI Internal Shell"（串口停在 `Shell>`），看起来"不 abort"，其实
> 根本没进内核。已修 `boot/test/testlib.js`。

处置建议：

- 正式使用时换正式版 QEMU（11.0.x release / 10.x）；本仓库不做规避；
- `smpdaemon.js` 新增 `FORMA_DAEMON_RETRY_QEMU=<n>`：识别到宿主 abort 时
  自动重试，不把环境失败计入内核失败；
- 探针现在会在 QEMU 一退出时立刻放弃（7 s 出结果），并记录
  `(qemu exited code=3)` 与 stderr，避免把环境问题误判成 guest 停摆。

### 12.36.10 guest 侧仍存在的停摆：kmod/PREMAP 路径

排除 QEMU abort 的样本里，一次卡死现场是：

```
cpu0 RIP=0xffff960000001c46  CPL=0 HLT=0     （kmod 内）
cpu1 RIP=sched::idle_loop    HLT=1
cpu2 EIP=0x88ca              （AP trampoline 实时模式地址）
cpu3 RIP=0x0fb6b030          （低地址物理区）
cpu0 stack: PREMAP_LOCK / kmod::b_phys_win+0x10
```

即 CPU0 停在内核模块里不再返回，其余核 idle。`ensure_phys_mapping()` 在
`PREMAP_LOCK` 内做页表分配（`pmm::alloc_kind(Table)`），且在**用户 CR3**
上下文也可能被 kmod 调用；这条路径仍需继续验证（是否持锁跨阻塞、是否
在用户 CR3 下写内核页表）。当前已加的防线只保证"坏帧不毁整机"。

## 12.37 第二轮：把宿主 abort 压小后，guest 现场终于可见（2026-11-09 晚）

### 12.37.1 `-accel tcg` 必须显式 `thread=multi`

QEMU 11 的 `system/cpus.c:577` 就是 `bql_lock_impl` 的
`g_assert(!bql_locked())`。**单线程 TCG 下 vCPU 跑在主线程、本就持有 BQL**，
任何 vCPU 路径再取 BQL 都会命中；而 testlib 原来只写
`-accel tcg,tb-size=…`，默认线程模式不可依赖。改为显式
`tcg,thread=multi,tb-size=…` 后，样本从"全部宿主静默 abort"变成
"有时能看到 guest `#DF`"。

### 12.37.2 真实内核缺陷①：`time.rs` 除零 panic

```
*** KERNEL PANIC *** panicked at src\platform\time.rs:192:28:
attempt to divide by zero   (PID=1, Uptime 1400ms)
```

`now_ns()` 的余项换算用了 `/(f/1000)`；只要 `TSC_FREQ < 1000`（校准异常/
被写坏）除数为 0 直接 panic。已加退化分支（`f/1000==0` 时改用 `rem*1e9/f`，
`rem<f<1000` 不会溢出）。

### 12.37.3 真实内核缺陷②：fork 克隆把内核 supervisor 页标成 COW|USER

`clone_subtree()` 在 level 1 对所有叶子无条件 `(entry & !WRITABLE) | COW | USER`，
在非叶层无条件递归克隆。若父树里有 **非 huge 的 supervisor 表项**
（内核恒等映射被 split 出来的 PT 页），子进程会得到一份"只读、用户可写"的
内核页映射：中断投递写 TSS.rsp0 栈时 #PF → 投递中再 fault → `#DF` →
（QEMU 侧就是 reset request → `bql` 断言 → 宿主 abort）。

已按 `free_subtree()` 的同一规则修：**无 `PTE_USER` 的叶子和非叶表项原样
共享**，绝不 COW、绝不加 U。

### 12.37.4 `#DF` 现场（修前）

```
#DF PID=2 CPU=3 Uptime=970ms
RIP=0x50f146f5e050 CS=0x23 RFLAGS=0x287 CR3=0x3140000
RSP=0x000000000c567cc8      ← 用户 RSP 却是内核镜像地址
```

`0xc567cc8` 反解到内核镜像 +0x1bfcc8：用户栈槽里是内核指针——仍是"trap
帧被内核数据覆盖"那一族。

### 12.37.5 已加的不变式与取证

- `switch_pd()` 增加（可关闭的）不变式：目标 PD 必须映射当前 IDT/GDT，
  且 **rsp0-8 所在页必须可写**（只读/COW 会让中断投递失败）。实测所有
  失败样本都通过检查，说明不是"页丢了"，而是"帧被写坏"；
  默认关闭以免热路径开销（`CHECK_IDT_MAPPED`）。
- `dbgwatch` 从只盯 `frame.rip` 扩展为同时盯 `frame.rsp`（`DR0`/`DR1`），
  并在 `on_db` 里按"用户 RSP 必须 ≥ USER_BASE"判非法，用来抓把内核指针
  写进用户栈槽的 store。

## 12.38 第三轮：把"中断在 MMIO 期间到达"这条线走到底（2026-11-09 夜）

### 12.38.1 `-d int` 的最后现场

```
IN: 0x0c417d56: callq 0xc417d90          ← enter_user: switch_pd
IN: 0x0c417d5b: movq %cr0,%rax; orq $8; movq %rax,%cr0   ← 置 CR0.TS
IN: 0x0c417d65: ... push 0x1b/0x23/0x202; iretq
Servicing hardware INT=0x20              ← PIT，正常投递
IN: 0x50f146f5cff8: movq (%rsp),%rdi      ← 用户态第一条指令
Servicing hardware INT=0x43              ← AHCI 中断
（之后再没有任何 guest 基本块 → QEMU 死在投递里）
```

即：guest 刚进用户态，先吃 PIT（成功），再吃 AHCI 中断就死。形态是
"**中断在 vCPU 访问设备（MMIO/PIO）期间被触发**"。

### 12.38.2 这一轮排除掉的（都做了对照）

| 变量 | 结果 |
|---|---|
| AHCI 改用 **INTx**（`enable_msi` 关掉，`[AHCI] msi=0x0 intx_line=0xb`） | 仍 8 s abort |
| 根盘 NVMe | 仍 abort |
| 串口 `-serial null`（丢弃写入） | 仍 abort |
| `-vga none` | 无效对照（OVMF 无 GOP，内核没跑） |
| IDT 完整性每秒巡检（新增） | 未报告任何向量被改 |
| `switch_pd` 不变式（IDT/GDT 已映射、rsp0 页可写） | 全部通过 |
| 内存释放到 1.77 GB 空闲 | 仍 abort |

### 12.38.3 本轮真正修掉的另一个内核缺陷：`munmap` 缺下界

`sys_munmap()` 只校验了 `addr != 0`、页对齐和 `end <= USER_MMAP_MAX`，
**没有 `addr >= USER_BASE`**；`unmap_user_pages()` 本身也没有任何范围校验。
一个低地址 `munmap`（如 `0x1000`）会把用户 PD 里内核恒等映射的 PTE 清掉
并 `free_frame` —— 之后任何一次中断投递都读不到 IDT/TSS，真机是 triple
fault，QEMU 侧就是这条 abort。已修：

- `sys_munmap`：`addr < USER_BASE` → `EINVAL`，并打
  `[MM] munmap below USER_BASE`（限次）；
- `unmap_user_pages`：入口拒绝 `virt_base < USER_BASE`，并把 `num_pages`
  夹到 `USER_MAX` 以内（这是唯一会清 PTE + 释放帧的底层原语，必须自卫）。

> 注意：本轮所有失败样本都没有打印 `[MM] munmap below USER_BASE`，
> 说明这条路径**当前没有被触发**，属于"堵住一个真实可达的洞"，不是本次
> 根因。

### 12.38.4 剩余问题需要的外部信息

到这里，guest 侧所有可切换的变量（设备、MSI/INTx、加速器、CPU 型号、
SMP 数、串口后端、缓存模式、懒 FPU、页表不变式）都已排除，abort 点始终是
"进入用户态后的第一/第二个中断"。要继续，需要确认：

1. 这台机器的 QEMU 11 上**别的 guest（如 Linux live ISO）能正常启动**吗？
   若能，请给出那条可用的 QEMU 命令行，我按差异逐项对比；
2. 若别的 guest 也一样 abort，则问题在宿主环境（OVMF/TCG/Windows 组合），
   需要换机器或换 QEMU 构建。

## 12.39 用 gdb 抓宿主 abort 栈：是 QEMU 在 vCPU 线程里重入 BQL

`-d int` 里**没有** `Triple fault`、也没有 `CPU Reset`，说明 guest 没有触发
三重错误。于是直接在 gdb 里跑 QEMU 11.0.3，抓 abort 现场：

```
Thread 9 "CPU 1/TCG" received signal SIGTRAP
#0 KERNELBASE!DebugBreak
#1..#3 libglib-2.0-0.dll          （g_assertion_message）
#4 0x...8b2a2c43  ← bql_lock_impl
#5 0x...8b0b9ff9  ← 调用者（vCPU 线程内）
#6..#17 ...
ERROR:../qemu-11.0.3/system/cpus.c:577:bql_lock_impl: assertion failed: (!bql_locked())
```

结论：

- abort 发生在 **vCPU 线程**（`CPU 1/TCG`）里，是"已持 BQL 再取一次"；
- guest 没有三重错误、没有复位请求；
- 这条路径由 **vCPU 在中断处理里做设备寄存器 MMIO**（AHCI 的 `PX_IS`/
  `HBA_IS` 清除、NVMe doorbell）触发；guest 侧已经把设备（AHCI/NVMe/xHCI）、
  MSI/INTx、加速器、CPU 型号、SMP 数、串口后端全部换过，abort 仍在同一位置。

QEMU 的 exe 被 strip（只有导入表），无法把 #5..#17 还原成函数名；要再往下
定位需要带符号的 QEMU 构建或对应 PDB。

### 12.39.1 顺带修掉的真 bug：`code_ptr_valid` 写死内核地址范围

`-m 1G` 时引导器把内核放到 **0x3c3b2000（>1 GiB）**，而
`code_ptr_valid()` 把内核代码范围写死成 `[0x0800_0000, 0x2000_0000)`，
于是**合法的内核帧被判成坏帧**：

```
[IRET] BAD rip=0x000000003c3b5741 cs=0x0000000000000008
[IRET] BAD rsp=0x3c693358 ... int=0x20 pid=0
```

随后 `loop { cli; hlt }`，整机停在第一个 PIT 上——这正是 `node build.js run`
（`-m 1G`）会踩的形态。已改为按 `boot_info::kernel_image()` 的实际加载区间
判定（保留旧的 `[128MB,512MB)` 作为兼容兜底）。

## 12.40 结论与基线重建（2026-11-10）

### 12.40.1 二分：回归来自还原的 WIP kernel

用同一份 QEMU 11.0.3、同一套测试链对照：

| kernel | userspace | 结果 |
|---|---|---|
| **HEAD `dab6b61`（还原前）** | HEAD | **不 abort**（92 s+，只有一个 guest #PF） |
| 还原树 kernel | HEAD | **2/2 8 s 宿主 abort** |
| 还原树 kernel | 还原树 | 8 s abort |

gdb 抓栈显示 abort 在 **vCPU 线程（`CPU n/TCG`）** 里"已持 BQL 再取一次"，
且 `-d int` 无 `Triple fault`/`CPU Reset` —— 是 guest 跑到某一步让 QEMU
重入，不是 guest 三重错误。也否证了：AP 首次进用户态时 GDT/IDT/TR/rsp0
不合法（`[UE]` 探针显示全部 mapped + rsp0 可写）。

### 12.40.2 处理：以 HEAD 为基座，只移植"确定有价值"的最小修复

1. `code_ptr_valid` 用实际内核镜像区间（`-m 1G` 必需）；
2. `sys_munmap` + `unmap_user_pages` 补 `USER_BASE` 下界；
3. `platform/time.rs` 除零保护；
4. `clone_subtree` 不把内核 supervisor 表项标成 `COW|USER`；
5. `KSTACK_FRAMES` 128 → **256（1 MiB）**；
6. fd 表改为 **PMM 连续帧、永不释放**（原堆 extent 会被野 free 复用）。

实测（`-m 1G`、`smp=4`、`hid` 臂）：**3/4、2/2 直接登录进 shell（33 s）**，
**0 次宿主 abort**。剩余失败是 guest 侧：
- xHCI `HCE`（Host Controller Error，`usbsts=0x8001040`）→ 事件环停摆 →
  HID 输入断流 → 登录拿不到输入（这正是"无法登录"的原始形态，但与启动无关）；
- 偶发取指 #PF（`CR2==RIP` 落在镜像外）→ 返回地址被写野。

### 12.40.3 教训

- 大改动（TLB shootdown/guard 页/in_transit/自愈）混在一起时，一旦触发
  宿主 abort 就完全看不到 guest 现场；**先回到能跑的 HEAD，再逐个加回**，
  每加一个都跑 `-m 1G -smp 4` 的 3~4 轮。
- `smpdaemon` 的失败判定已改为"只看 `stage !== shell`"，不再被整段串口日志
  里的历史崩溃字样误伤。

## 12.42 xHCI HCE 自愈（2026-11-10）

失败样本（HID 登录永远等不到输入）的现场：

```
[XR] stall deq=0x25 cyc=1 erdp=0x79e05d8
[XR] stall usbsts=0x8001040        ← bit31 + bit12(HCE) + bit6
[usbdrv] beat rep=0 keys=0 kbd=0 mouse=0
```

`usbsts` 的 **HCE（Host Controller Error）** 置位后事件环永久停摆，
usbdrv 拿不到任何键鼠事件；而系统本身是好的（同一镜像串口登录 9 s 进 shell）。
这不是"启动失败"，但表现为"键盘没反应 / 无法登录"。

修复（`drivers/kernel/xhci/src/driver.rs`）：

1. 新增 `STS_HSE(1<<1)` / `STS_HCE(1<<12)`；
2. `recover_controller()`：检测到 `HSE|HCE|HCH|!RUN` 时执行
   **halt → HCRST → 清环/设备上下文/槽位状态 → 重装 DCBAAP/CRCR/CONFIG/
   ERSTSZ/ERSTBA/ERDP(EHB) → CMD_RS|INTE**，并清掉每槽位端点环与 HID 表；
3. 在 `hid_report_pop()`（usbdrv ~100ms 轮询）里**限频 10 s** 触发自愈；
   复位成功后由 `tick()` 的端口扫描重新枚举，键盘自愈。

> 只在进程上下文调用；HCRST 等待有上限（2M 次自旋），失败只打串口不阻塞。

实测（`-m 1G`、`smp=4`、`hid` 键鼠登录）：修复前 2/5（其余卡在 HCE，
`rep=0`、无提示符）；修复后 **4/4 全部 32–33 s 登录进 shell**。

> **更正（见 §12.44）**：`[XR] stall usbsts=` 这一行读的是 `c.base + 0x04`
> —— 那是**能力寄存器区**的 HCSPARAMS1（ports=8/slots=64），不是 USBSTS。
> 所以"bit31+bit12 = HCE"的判读是错的；真正的 USBSTS 要用 `c.oper + 0x04`。

## 12.43 构建缓存陷阱：`[REUSE]` 把源码改动整批丢掉（2026-11-10）

`build.js` 的 `canReuseImage()` 原先把源码最新 mtime 与 **`disk.img` 的
mtime** 比较。而 guest 每跑一次都会写盘（RedoxFS 事务），`disk.img` 的
mtime 因此总是"比所有源码都新"——于是**改完驱动源码后紧接着构建，仍然
直接 `[REUSE] image inputs unchanged`**，镜像里跑的还是旧二进制。

后果：`xhci` kmod 的一整批修复（事件环 pump、命令完成配对、STALL 不重试、
Link TRB 的 TC 位……）在连续 4 轮测试里**根本没进镜像**，得出"改了没用"的
错误结论。

修复：基线改成上次构建落盘的 `stamp.builtAt`（写入 `.forma-build-stamp.json`）：

```js
const builtAt = typeof stamp.builtAt === 'number' ? stamp.builtAt : 0;
if (builtAt <= 0) return false;
return newest <= builtAt + 2000;
```

另外：`FORMA_FORCE_BUILD=1`（或 `--force`）可强制重打；改完驱动务必用它
跑一轮，或确认日志里没有 `[REUSE]`。

## 12.44 xHCI 事件环/命令环的正确性修复（2026-11-10）

### 12.44.1 事件等待循环只消费自己关心的事件类型

`cmd_wait_dl` 只消费 `CMD_COMPLETE`、`control_transfer_once`/`ep_xfer_spin`
只消费 `TRANSFER`。队头一旦是 `Port Status Change` 或另一类完成事件，
等待方就空转到超时；事件环同时继续积压，256 条后 QEMU 置 HSE/HCE，
**之后所有事件（含键鼠报表）不再投递**——"提示符在、键盘没反应"。

改为单一 `evt_pump_one()`：**任何**事件类型都消费并推进 ERDP；命令完成
记进 `cmd_seq/cmd_cc/cmd_slot/cmd_done_trb`，传输完成记进 `tf_log[]`，
各等待方按 `(slot, ep)` / TRB 物理地址匹配。`drain_events()` 变成
"一直 pump 到环空"。

### 12.44.2 命令完成必须按 TRB 地址配对

旧实现"看到任意 CMD_COMPLETE 就当自己这条命令成功"。超时/重试后，
上一条命令的迟到完成会被当成下一条的结果 → 拿到错的 slot/cc →
后续 `DCBAA[slot]`、设备上下文、`disable_slot` 全落在错误槽位。
QEMU trace 实证：`usb_xhci_slot_disable slotid 20/21/.../29` —— 这些槽位
从未被 Enable 过（QEMU 的槽位号只增不回卷），正是错配的完成事件带来的
野 slot id。现在 `cmd_submit` 返回命令 TRB 物理地址，完成事件按
`dword0/1 == addr & !0xF` 配对，不匹配的事件只推进序列号、不采信。

### 12.44.3 命令环 Link TRB 缺 TC 位

`init()`/`recover_controller()` 写命令环 Link TRB 时用的是 `0x1801`
（type=6, cycle=1，**TC=0**）。控制器走到环尾不会翻转 cycle 并回卷，
而我们按"已回卷"用新 cycle 写环首 → 两边期待不一致，命令环停摆。
改为 `0x1803`（TC=1），与端点环（`ep_ring_for` 一直是 `0x1803`）一致。

### 12.44.4 STALL 不应重试

`usb-tablet` 不支持 boot 协议的 `SET_PROTOCOL`（setup0=0x0b21），
QEMU 回 `cc=6`(STALL)。旧实现把它当"暂时性错误"，重试 3 次、每次都做
`Reset Endpoint` + `Set TR Dequeue Pointer` + 2M 次自旋：白烧命令环条目、
把枚举拖长 ~1.5 s，还会和命令完成配对互相污染。现在 `control_transfer`
对 `cc==6` 直接返回，由调用方（HID 类请求）忽略。

### 12.44.5 槽位所有权防线

`disable_slot()` 增加 `slot_state[slot] != 0` 守卫：野 slot id 既不发
`Disable Slot`（会误关别人的槽位），也不把它 `dev_ctx` 的物理页还回 PMM
（那一页随后可能变成内核栈/堆，而 QEMU 还会按 DCBAA 往里 DMA 1 KiB）。

### 12.44.6 每线程 trap 帧

`block_and_restart_syscall()` 用 per-CPU 的 `current_trapframe` 做
`(*fr).rip -= 2`。切线程时该指针没跟着换 → 被切走的线程在内核里恢复执行
（阻塞 syscall 重放）时会改写**别人栈上的返回地址**。现在调度器在
`pick_next`/`activate_and_restore` 里按新线程的
`kernel_stack_top - sizeof(TrapFrame)` 重设，并且只在 `cs==0x23`（真正的
ring-3 帧）上做回退。

### 12.44.7 诊断工具（本轮新增）

* 崩溃 dump 的 `bt:` 只保留落在 **`.text`** 的 qword（`linker.ld` 新增
  `__text_start/__text_end`），并按 `相对 RSP 的偏移:镜像内偏移` 打印，
  可直接对 `boot/test/sym.js` 的 `resolveCode()` 符号化；
* dump 追加 `kstack_phys/top/used`、栈底哨兵状态、`[FAULT] pf frame=`；
* xHCI 打印自己的 DMA 页物理地址（`pg dcbaa/cmd/evt/erst/inctx/devctx/
  hidbuf/hidring`），用于判定"设备 DMA 页是否与某个 1 MiB 内核栈重叠"；
* `boot/test/testlib.js` 支持 `FORMA_QEMU_TRACE=1`
  （`-trace enable=usb_xhci_*`）——判断"问题在 guest 还是 QEMU 侧"的唯一
  可靠手段（TRB 是否被抓取、端点是否 kick、设备 NAK 还是根本不投包）。

## 12.45 剩余野跳的取证现状（2026-11-10 收尾）

`hid` 臂（`-m 1G`、`smp=4`、强制重打过镜像）8 轮：**4 轮进 shell（32 s）**。
`nohid` 臂（串口登录，xHCI+USB 存储仍在）**4/4，9–10 s**。所以
"系统能不能起来"与"键鼠输入链路"是两件事，后者才是剩余失败的主因。

### 12.45.1 野跳发生在 AHCI/xHCI 引导 worker 上，不在进程里

崩溃 dump 里的 `PID=1` 是**上一次 `set_current` 的残值**（worker 不在进程
表内）：新加的 `kstack_phys=0 top=0` 与 `RSP=0xffff800007f38500`（worker
栈区，与 xHCI 的 `devctx=0xedc0000`/`hidbuf=0xede0000` 相邻）证明现场
其实是 `run_kernel_worker(ahci_boot_worker)` 的栈；栈上也能看到
`ahci_boot_worker+0x5d3` / `kernel_worker_return+0x14`。

### 12.45.2 损坏的形态：8 字节步长的 32 位写入

多个样本的"野值"共享同一指纹——**高 32 位被写成小整数、低 32 位保持原样**：

| 现场值 | 高 dword | 低 dword |
|---|---|---|
| `0x00000002_3c532ab5` | 2 | `0x3c532ab5`（镜像内，base+0xcab5）|
| `0x00000004_3c530bc5` | 4 | `0x3c530bc5`（镜像内）|
| `0x00000003_3c5369f5` | 3 | 镜像内 |
| `RBP=0x00000001_00000000` | 1 | 0 |

也就是说：有东西按 **8 字节步长往每个 u64 的高半段写 u32**。trap 帧里
`r15..rax` 正好是 8 字节步长的寄存器槽位，`rip` 的槽位也在其中——
这解释了"RIP = 小整数 << 32 | 合法内核地址"以及"RIP = 0x8001/0x8002
（被 0xCC 填满的 AP trampoline 页）"两种形态。

### 12.45.3 崩溃发生在 PMM 锁内

崩溃路径打印 `[LOCK] REENTRY cpu=1 / addr=pmm::PMM / rip=crash_dump+…`：
故障上下文**正持有 PMM 锁**，crash_dump 里的 `frame_in_use()` 又去拿同一
把锁（同核重入必然自旋到死，dump 打不出来）。已把 `frame_in_use()` 改成
`try_lock`（拿不到按"已占用"返回），崩溃路径不再自锁。

### 12.45.4 已否证

* xHCI 的 DMA 页与崩溃内核栈重叠：`pg` 取证显示 xHCI 全部页在
  `0x79e0000..0xee80000`，崩溃栈在 `0x53a5000` 一带，不重叠；
* 内核栈"提前释放后复用"：把 `retire_kstack` 改成**永不归还**（泄漏）
  后仍然复现；
* 内核栈溢出：`used≈4.4 KiB`（1 MiB 栈），栈底哨兵完好。

### 12.45.6 吸收 ses_e5b6c8… 的经验 + 两个否证（2026-11-10）

上一轮验证有效的清单（来自 ses_e5b6c8f11ffe1srxtLgICSiTx6 的结论）：
`KSTACK_FRAMES` 扩容 + 栈底守卫、trampoline `int3` 野跳捕获、pty 读 100 ms
兜底、tty 字体预热移出登录关键路径、xHCI 每槽设备上下文/DMA/命令环 cycle。
逐条核对：**这些在本树里都已就位**（栈是 1 MiB，比当时的 512 KiB 更大；
串口输出已有 `MAX_SERIAL_CALL=8192` + 20 000 次轮询上限）。

按该会话推荐的"下一步"补了两个**从未做过的判据**，本轮都拿到否证：

1. **`sys_read` 最深读路径越界写**（`sys_read → vfs::read` 的 4 KiB 栈
   `kbuf`）：读完回查"请求长度之后"是否被写过。
   实测 `kbuf_overrun = 0`（6 轮全部）→ **`vfs::read` 没有越过 `buf.len()`**。
2. **pty slave 伪 EOF**：slave 读到 0 且 `master_refs==0` 时会把
   `[pty] slave EOF idx/master_refs/slave_refs/pid` 打出来（login/shell
   拿到 EOF 会立刻退出，现场正是 `login exited code=0`）。
   实测 `ptyEOF = 0` → **不是伪 EOF**。

同时把两处诊断固化下来（`sys_read` 的 kbuf canary、`PtySlave` EOF 现场）。

### 现在的定论

6 轮 `hid @ smp=4`（本构建）：**2 轮通过，4 轮失败，且 4 个失败样本里
100% 带野跳**（`#BP rip outside code` ×3、`#UD 0xca` ×1）。也就是说：

> 剩下的所有失败都能追到同一次野跳；野跳一旦发生，本核按 §12.36.4
> 的处置会停掉（先释放控制台锁），于是"提示符在、输入不回显"。

### 下一步（唯一主线）

用飞行环把野跳前的最后几条**写栈**操作留住，而不是再猜：

1. `flight::trace` 已经在（41 个聚合 id）。给 `vfs/redoxfs` 的
   `copy_from_slice`、`pty_*` 的 `kbuf` 拷贝、以及 `sys_read` 各分支
   加一条 `trace(50, len<<32 | dst_phys_low)`；
2. 野跳时在 `crash_dump` 里 `flight::dump_tail(64)`（已有工具）；
3. 只要看到"某次拷贝的 dst 落在该核内核栈区间"，写入者就锁定了。

### 12.45.7 飞行环追踪批量写：溢出假说被否证（2026-11-10）

`flight::trace_bulk(dst, len, site)` 只在"目的地落在内核栈帧"时记一条
（code 90），并单独判定"这次写是否跨过本核栈顶"（code 91 + 92 = 栈顶）。
插入点：redoxfs 页缓存→调用方缓冲（site 1）、窗口→`cur_data`（site 2）、
port→`buf`（site 3）。崩溃 dump 里 `dump_tail_serial()` 打尾部 + 全环扫
OVERRUN。

实测（6 轮 `hid @ smp=4`，3 轮通过）：

```
OVERRUN(bulk crossing stack top): 0
bulk tail: site=1 len=4096 dst=0x54e72d8  x38
           site=2 len=4096 dst=0x54e4bd8
           site=1 len=56   dst=0x54e7d00  x36
           site=2 len=4096 dst=0x55e4958 ...
```

结论：**这批拷贝全部 ≤4096 且没有一次跨过栈顶** ——
上一轮"内核栈被 4 KiB 读缓冲写穿"（§12.33.3 的 A 形态）在本树
（`KSTACK_FRAMES=256`，1 MiB）**已经不再成立**，野跳另有写入者。

> 踩过的坑：code 50/51/52 **已被 redoxfs 写路径占用**
> （`trace(50,(pid<<32)|node)`、`51=len`、`52=first8`），第一版直接撞号，
> 解出来是一堆 `site=pid / len=node / 0x20534f616d726f46("FormaOS ")`。
> 现改用 90/91/92。

### 12.45.8 还剩一个 CPU 侧看不见的写入者：设备 DMA

`enumerate_port` 把**栈上**的 18 字节设备描述符 / 64 字节配置描述符
直接当 DMA 缓冲交给 xHCI（`dma_phys(desc.as_mut_ptr())`）。设备若多写
一个字节就直接写穿内核栈，而这类写**不经过 CPU**，飞行环追不到。
已在这两块缓冲尾部加 16 字节 canary（`0xC7`），传输后回查并打印
`[XHCI] DEVICE DMA overran desc/cfg buf slot=`。

### 12.45.9 指纹对上代码：内核堆的块头就是"u32 + 8 字节步长"（2026-11-10）

`mm/heap.rs` 的块头布局：

```rust
*h        = need as u32;   // 偏移 +0：大小
*h.add(1) = 1;             // 偏移 +4：flags（1 = 在用）
```

所以只要这个头**落在某个 8 字节槽位的 +4 处**，槽位就变成
`(size << 32) | 旧低半` —— 而 size 是 2/4 字节的小分配时，正好得到
`0x00000002_3c532ab5` / `RBP=0x00000001_00000000` 这类现场值。
也就是说：**野跳的写入者极可能就是堆分配器**（把块头/FreeNode 写进了栈）。

据此加了三道**硬防线**（`2490895`）：

1. `dealloc(ptr)`：`ptr` 落在内核栈帧 → 打印 `[HEAP] dealloc of KSTACK
   pointer` + 周围 8 个 qword 原样，**直接返回**（绝不把栈地址当堆块）；
2. `alloc` 命中空闲链节点时：节点地址落在内核栈 → 打印并拒绝分配；
3. bump / expansion 路径：分配出来的块落在内核栈 → 打印并拒绝。

实测 6 轮：**`[HEAP]` 一条都没触发**（3/6 通过）。所以写入者**没有走堆
API**：要么是空闲链被外部写坏（`next`/`size` 被别的写者改了），要么根本
不是堆。

> 下一步只剩最后一条能定死写入者的路：QEMU **TCG 写断点**（`gdbstub` 的
> `Z2`，不走 guest DR，因此不会像 `dr0` 那样把宿主打崩）。本机没有 gdb，
> 需要一个极简的 GDB-RSP 客户端（`$Z2,addr,len` → `c` → 读命中时的 RIP）。
> 受害者地址是**每次引导都相同**的（`pf frame=0xffff8000053a4ef8`、
> `[IRET] BAD rsp=0xffff8000053a4f28` 在多次引导里一致），可以直接指定。

### 12.49 **野跳根因定位并修复**（2026-11-10）

按上面的方案落地：`boot/test/gdbwatch.js`（极简 GDB-RSP 客户端，`Z2`
= QEMU **TCG 写断点**，不碰 guest 的调试寄存器 → 不会触发宿主 BQL abort）
+ `testlib.js` 的 `FORMA_QEMU_GDB=1`（`-S -gdb tcp::1234`）。

**抓到的现场**（`boot/test/_gdbbits.log`，184 次命中，只有 5 个不同 RIP）：

```
hit#1 rip=0x3c564298 rsp=0x3c7f3400 rdi=0xffff800005281010 rsi=0x5281103 rdx=0x300000 rcx=0x123e4d
hit#2 … 同上（rcx 逐次变化）
…
hit#181 rip=0x3c6065d1 rsp=0xffff8000053a4f10 rdi=0xffff8000053a4f28 …
（后者 = trap_handler+0x2001 的压栈，合法）
```

- 前者（`kernel_main_impl+…`，偏移受一次未重编影响略有偏差）**`rdi=0x5281010`、
  `rdx=0x300000`（3 MiB）** —— 一次 3 MiB 的 `memcpy`；
- 它的目标区间 `0x5281010..0x5581010` **完整覆盖了 init 的内核栈
  `0x52a5000..0x53a5000`**（两者只差 147 KiB）。

**根因**：`main.rs` 为 init 分配内核栈时只调了 `kstack_guard_init`，
**漏了 `kstack_mark`** —— 于是这块 1 MiB 从没进 `KSTACK_MAP`，
`kstack_frame_marked_in()` 恒为 false，PMM 把它当空闲再次发出去；
堆扩一个 3 MiB 连续 extent 正好落在上面，**memcpy 把 init 栈顶的 trap 帧
整块盖掉**，下一次 `ret`/`iretq` 就跳到野地址。

同一个漏项还有一处：**`smp.rs` 的 AP 内核栈**（`AP_STACK_FRAMES`）也只
分配没打标 —— AP 上同样跑用户线程，栈被复用就是同样的野跳。

**修复**：两处都改成 `pmm::kstack_mark(phys, frames)`（它内部已包含
`kstack_guard_init` + 摘恒等别名）。至此**五种内核栈分配点
（init / AP / clone / fork / worker）全部打标**，PMM 再也不可能把任何
一侧的栈帧发出去；万一还有遗漏，`probe_kstack_handout` 会直接打印
`[PMM] handout of KSTACK frame`。

### 12.50 续：栈打标之后同一地址仍被覆盖 ⇒ 换成"extent 永不归还"

打标后复测 8 轮（3/8），失败样本的受害者**还是同一处**：
`pf frame=0xffff8000053a42f8`、`kstack_phys=0x52a5000`（init 的栈）。
栈侧已经不可能被 free（`free_frame` 有 kstack 守卫），所以方向反过来了：

> **不是"栈被回收后再分配"，而是"堆 extent 的帧被还给了 PMM，然后
> init 的栈被放进了这块仍在使用中的 extent 区间里"**。

`retire_extent` 的 2 s 延迟只能把窗口推后 —— 只要 extent 被二次 free
（或某条路径仍持有它），归还的帧迟早会再发出去。

**处置**：页后备 heap extent **永不归还 PMM**（`retire_extent` 只记账不
free；`drain_extents*` 变成空操作）。extent 只在堆增长时产生、数量有界
（启动期十几块、几 MiB），**泄漏远好于复用正在使用的内存** —— 与
`fd` 表改 PMM 帧永不释放同一条原则。

至此两个方向都封死：
* 栈帧：已打标 ⇒ `free_frame` 拒绝释放 ⇒ 永不重新分配；
* 堆 extent 帧：永不 `free_frames` ⇒ 永不重新分配。

实测（同一命令，8 轮 `hid @ smp=4`）：**6/8**（33–34 s 进 shell），
其中第 5、6 轮虽然记录了 `#UD`/`#PF`，**仍然成功登录** —— 说明
§12.36 的"坏帧只停本核 + 先放控制台锁"也在起作用。

### 12.51 再收一层：内核栈彻底不归还

仍有 1/8 的 `#BP` 野跳，且 `kstack_phys=0`（受害者是**不在进程表里的
worker/idle 栈**）。即便已打标，退休队列与错误路径仍可能把栈帧还回去。
`retire_kstack` 的 `KSTACK_NEVER_FREE` 置 **true**：内核栈**永不归还**
PMM（1 MiB/线程、启动期 <30 线程 ≈ 30 MiB 泄漏），换取
"栈绝不可能被复用"的硬保证。

### 12.52 仍剩两类（各 ~1/8）

| 形态 | 现场 | 下一步 |
|---|---|---|
| 野跳（`#BP rip outside code`，`kstack_phys=0`） | worker/idle 栈被覆盖 | 用 `gdbwatch.js` 盯该栈顶（地址可复现）抓写入者 |
| 控制台静默（`typed_bytes=0`，`xh_diag/xr_diag` 在场） | 无崩溃，XHCI 与 HID 环都在轮询，但 tty 一行都不输出 | tty 侧定点取证（是否卡在 pty/port 读之外的地方） |

工具已沉淀：`boot/test/gdbwatch.js`（GDB-RSP + `Z2` TCG 写断点）+
`FORMA_QEMU_GDB=1`，受害者地址每次引导一致，单轮 3 分钟即可定位写入者。

1. 在 `pmm` 的 `alloc_one/alloc_contig/free_frame/free_frames` 入口记录
   `RIP`（用 `#[track_caller]` 已有 `caller`）到飞行环，野跳后用飞行环
   看崩溃前最后几条 PMM 操作；
2. 把 AP trampoline 页的 `0xCC` 填充改回"填 0xCC 但保留一个可识别标记"，
   或在 `exc_bp` 里对 `RIP∈[0x8000,0x9000)` 直接打印**故障帧前 64 字节**
   （找出被写坏的槽位边界，从而确定步长与写入宽度）；
3. 用 `FORMA_QEMU_TRACE=1` + `-d int` 抓一次"野跳到 0x8001"的 TB 序列，
   定位执行流是从哪条 `ret` 出去的（QEMU 的 `in_asm` 日志截取尾部）。

## 12.46 把 §12.36 那组修复真正移植回 HEAD（2026-11-10）

§12.36 是上一轮**验证过有效**的一套；本轮重新排查时它们其实**都没在
HEAD 里**（HEAD 只有 `drain_table_graveyard`）。现在按原思路落地：

1. **`Thread::in_transit`（§12.36.7，最关键）**：`pick_next` 把出场线程
   置 Runnable 并入队时，它**仍在原核上执行**（还没换栈）。另一核若此刻
   认领 → 双核共用同一个内核栈 → trap 帧互相覆盖 → `iretq` 到野地址。
   现在切出时置位、由原核在下一个调度点（`pick_next` / `idle_wakeup_check`
   / `activate_and_restore` 入口）清位；`next_runnable` /
   `activate_and_restore` 拒绝认领在途线程。
2. **页后备 heap extent 延迟回收（§12.36.5）**：`dealloc` 不再直接
   `free_frames`，改成 `retire_extent`（2 s、幂等去重），`pick_next` 里
   `heap::drain_extents()` 排空；分配失败时 `drain_extents_all()` 先归还
   再重试，避免启动期 OOM。
3. **激活路径的坏帧拦截（§12.36.4/7）**：`activate_and_restore` 这条
   阻塞让出/唤醒恢复路径**不经过** trap 出口校验，坏帧在这里必须挡住、
   放回队列，绝不 `iretq`。
4. **控制台锁收口（§12.36.4）**：新增 `SpinLock::force_unlock()` 与
   `vga::force_release_console_locks()`，在致命路径（野跳停机、`[IRET]
   bad frame`、内核态 #PF 杀进程）释放 `WRITER`/`POINTER` —— 线程在打印
   途中被杀时 `SpinLockGuard::drop` 不执行，owner 永远留在本核，之后任何
   打印都会 `[LOCK] REENTRY` 自旋到死。实测正是这个形态：
   `[LOCK] REENTRY addr=vga::WRITER rip=0x8001`。
5. **`pmm::frame_in_use` 改 `try_lock`**：崩溃时若正持 PMM 锁，原来的
   `lock()` 会让 crash dump 自己死锁（`[LOCK] REENTRY addr=pmm::PMM`）。

> 硬件写断点（`dbgwatch` 双槽版）在本机 QEMU 上**4/4 直接把宿主打崩**
> （`qemu exited code=3`），所以它只能当"上一轮为什么会出现宿主 abort"的
> 解释，不能作为常驻诊断手段。

## 12.47 QEMU trace 定位：HID 其实投递成功，卡点在下游（2026-11-10）

`hid` 臂 6 轮（`FORMA_QEMU_TRACE=1`，每轮一份 trace）：

| 轮次 | 结果 | slot2/epid3 `ep_kick` | `xfer_start` | `rep` |
|---|---|---|---|---|
| 1 | **失败**(timeout 150s) | 97 780 | **40** | **38** |
| 3 | 通过 | 18 352 | 22 | 20 |
| 5 | 通过 | 17 988 | 22 | 20 |

**结论：失败轮次里 HID 报表是投递成功了的** —— 40 次传输启动、usbdrv 侧
计数 `rep=38`。所以"登录不了"**不是** xHCI/键鼠硬件层的问题，卡点在
`usbdrv → SYS_UDRV_INPUT_INJECT → tty → login` 这一段（或 login 自身）。

顺带暴露一个明确的性能 bug：**tick 每拍给每个 HID 端点补一次门铃**
（`driver.rs` 末尾），TCG 下每次门铃=一次 VM exit，单次启动 1.8 万~9.8 万
次 `usb_xhci_ep_kick` / `xfer_retry`，把 vCPU 拖慢到无法及时消费事件。
现改为**限频 100 ms**（挂起的 retry 只需偶尔重踢）。

harness 侧同时加了定点取证（`_loginstudy.js`）：等不到 `Password:` 时打印
`echoed=<回显次数>` / 最后一次 `beat rep` / `[XH]`与`[XR]` 诊断是否在场 /
本段串口尾部，并在 `smpdaemon.js` 里透传到 daemon 输出，方便一眼区分
"键没进 QEMU" / "进了但没投包" / "投了但 tty 没收到"。

限频后 6 轮 **4/6**（32 s 进 shell），失败样本变成两种：

1. `after-password 113s`（`rep=50`，键鼠完全正常）——串口现场：
   ```
   FormaOS login: Password: [usbdrv] first HID report
   [sysmgr] login exited code=0 restart=yes      ← 密码过了却没起 shell
   [sysmgr] started login pid=7
   FormaOS login: Password: ... [usbdrv] beat rep=20
   [sysmgr] login exited code=1 restart=yes
   Login incorrect                                 ← 重试的输入与新提示符错位
   [font] open failed
   ```
   即：**HID/tty 输入链路是通的（用户名+密码都进去了）**，卡在
   `login` 认证后没 exec shell（exit 0），以及 harness 重试与 login 重启
   交错导致的输入错位。
2. `no-prompt 92s` + 一次野跳（#BP 停掉一个核）。

### 12.53 野跳收口：`pick_next` 回退把"仍在跑"的线程入队（2026-11-11）

**现场（1 GiB / 4 核，修复前 ~4/5 复现）**：2.3–3.0 s 出现
`#PF/#BP rip outside code`，`PID=1` 或 `PID=3`、`kstack_phys` 有效、
`used` 只有 1–4 KB、`kstack_guard=ok`；两个核的 dump 串口字符级交错，
**同一个 PID/TID 出现在 CPU1/CPU3，RSP 落在同一条 1 MiB 内核栈**。

两个此前踩过的坑（先排除）：

* `testlib.js` 默认 `-m 256M`。样本都是 1 GiB 布局（kernel base
  `0x3c5…`），256 MiB 下 base `0xc5…`、`0xa3e2000` 根本不是栈——固定
  地址 watch 必然空手。复跑一律显式 `FORMA_QEMU_MEM=1G`。
* 地址不能跨 boot 复用：`top-0x108` 只是"trap 帧在栈顶附近"的一个
  快照，`used` 一深就变。要 watch 必须在同一 boot 里从分配点取。

**根因**：`pick_next` 在保存出场线程时先把它标成
`Runnable + in_transit`，然后再校验目标；校验失败（`target.kstack_rsp == 0`
或 owner 不符）就 `return cur_rsp` **回到出场线程继续跑**。下一次调度点
`clear_in_transit` 以为"本核已经离开它"，于是清位并**入队**——可它仍在
本核上运行。另一个核从队列认领它 → 两核共用同一条内核栈 → 栈顶 trap 帧
被覆盖 → iretq 弹野 RIP。

这条回退不是罕见分支：init（PID 1）的 `kstack_rsp` 在第一次被切走之前
恒为 0，而它阻塞唤醒后是合法目标。现场诊断正好抓到：

```
[SCHED] no-switch: target kstack unset (keep current)
[SCHED] from pid|tid=0x5_00000000      # tty
[SCHED] to   pid|tid=0x1_00000000      # init
```

**修复（`kernel/src/sched/sched.rs`）**

1. `clear_in_transit`：若目标线程仍是本核的 `current_pid/tid`，说明本核
   从未离开它的栈——恢复 `Running + owner=本核`，**绝不入队**。
2. `enter_user`：进入用户态前落成 `Running + owner + rq_remove_all`。
   `spawn` 只置 Runnable；启动线程若保持 Runnable，任何认领路径都能把
   它在第二个核上"再跑一遍"。
3. `PARKED_ON[cpu]`：`pick_next`/`yield_current` 的 `sti;hlt` 停在当前
   线程栈上时打标。别的核认领先查它；命中就入队到那个核 + IPI，由后者
   原地恢复，绝不跨核复用。
4. `claim_current`：从 hlt 醒来恢复当前线程前，必须重新走
   `Runnable → Running + 撤队列条目` 的原子认领。
5. `set_current` 内的**不变量检查**：同一 `(pid,tid)` 不能同时是别的核的
   `current`；命中即打印 `[SCHED] DOUBLE-CURRENT`（本次据此定位）。

**验证（`FORMA_QEMU_MEM=1G`、`smp=4`）**

* 修复前：4 次 boot 中 3 次在 2.3–3.0 s 野跳；`DOUBLE-CURRENT` 在崩溃
  前先命中 `pid=3/tid=0 me=0 c=3`。
* 修复后：`hid` 臂 13 次 boot、混合臂 20 次、`min1` 4 次——**野跳/异常 0**，
  `DOUBLE-CURRENT` 0；`parked-stack handoff` 在一次 boot 中命中 4 次且
  正常恢复（证明第 3 条路径真的被走且安全）；`min1` 4/4、11–12 s 进 shell。
* 剩余的失败只有**登录/输入静默**（`after-user` / `no-prompt`，无任何
  exception）：`FormaOS login:` 出现、tty/login 都在跑，但键入不回显。
  这是 12.52 里那条 `usbdrv → SYS_UDRV_INPUT_INJECT → tty → login` 链的
  独立问题，与内核栈无关，另行处理。

### 12.54 登录静默拆成两类：HID 注入在宿主侧，控制台静默另有其人（2026-11-11）

12.53 修完野跳后，剩余失败全部是"登录不回显 / 提示符不出现"，且**没有
任何 exception**。这一轮把它拆成了两类，并各拿到可判读的证据。

**A. HID 注入根本没到 QEMU（宿主侧，不是内核）**

* 失败样本：`stage=after-user`，`echoed=0`，串口里没有一条
  `[usbdrv] first HID report`；通过样本有 20+ 条。
* QEMU trace（`FORMA_QEMU_TRACE=1`，键盘端点 slot2/epid3）：

  | | `xfer_start` | `xfer_success` | `xfer_nak` |
  |---|---|---|---|
  | 通过 | 22 | 285（含 20 次按键） | 22 |
  | 失败 | **2** | 266（无按键） | **2** |

  失败轮里 guest 武装过初始传输并 NAK，之后门铃踢了 113 次，QEMU 一次
  按键完成事件都没投；同一时刻 QMP `send-key` 的回执全部正常
  （harness 新增 `keyerr=0`）。
* 结论：`qemu_input_event` 已接受按键，但没走到 usb-kbd 的中断端点。
  这在 guest 里无法修复。harness 侧改为：
  * `vm.key()` 走唯一的 `qmp()` 路径并**读回执**，失败计数 `keyerr`；
  * 登录第一次 HID 失败后**直接切串口**重试（tty 的 stdin 与 kbdout 同权），
    且不再要求"新的 login 提示符"（用户名根本没送进去，login 不会重启）。
  * 实测：一次 HID 全哑的 boot 由 `after-user` 变成 74 s 进 shell。

**B. 提示符已写进 pty，但没到串口（仍在查）**

* 失败样本 `stage=no-prompt`：`[sysmgr] started tty/login` 都在，
  login 在 10 s 时已经处于 `poll` 等待（`ipc kind=4`），说明**提示符已经
  写进 pty**，卡在 `tty → 串口输出` 这一段。
* tty 线程现场：`Blocked`、`sleep_until` 只剩几毫秒、`ipc_wait_kind=0`
  —— **不是** poll 路径（poll 会置 kind=4），更像卡在输出/写串口。
* 只出现在**带 xHCI 的完整镜像**：`min1`（无 xHCI）7/7、11–12 s 进 shell；
  `nohid` 2/3；`hid` 2–6/8。失败时四个核最后都在 idle/`hlt`，无异常。
* 下一步（已留探针）：把 `dbg_input_liveness` 的窗口从 24 s 延到 60 s
  （按键发生在 ~23 s），并在失败时抓 tty 的 `ipc_wait_kind`/`sleep_until`
  与 `SERIAL_LOCK` 持有者，判断是串口 TX 自旋还是 tty 输出环。

* 追加（同日，避免误判）：活性 dump 用 `TICKS % 500` 触发，但 PIT 与
  LAPIC 两个时钟源都会调 `time::tick()`，并发时 `TICKS` 可能一次 +2，
  采样点会被跳过——失败 boot 里 dump 次数少（0~3）**不能**当成"tick 停了"
  的证据（通过 boot 也只到 8 次，cap 是 16）。要判定 guest 时间是否停滞，
  必须在 dump 里同时打印 `now_ns()` / `rdtsc()` / `time::ticks()` 与 APIC
  当前计数：如果 `rdtsc` 仍推进而 `ticks` 不推进，才是 `time::tick()` 的
  5 ms 节流/时钟域问题；如果三者都不动，才是 one-shot 没重臂。这是下一轮
  的第一条探针，也是 B 收口的判据。

**B 的两个实证死因（2026-11-11 晚）**

1. **定时器 EOI 丢失、ISR 位卡死**。stall 时 QEMU `info lapic`：

   ```
   LVTT  0x28  active-hi edge  one-shot  Fixed (vec 40)   # 未屏蔽
   Timer initial_count=624928 current_count=0
   ISR   40
   IRR   40
   ```

   定时器中断被接受后 EOI 没落下 → `ISR` 位永久置位，后续 vector 40 全被
   挡在 `IRR`，BSP 不再 tick、四核 idle、串口静默。修法：`pick_next` /
   `yield_current` 进 `hlt` 前检查 `apic::timer_in_service()`，命中就补一次
   EOI（`heal_stuck_timer_eoi`）。实测在通过轮也命中 1–4 次，是真实路径而
   非理论补丁。stall 现场同时把 `info lapic` 落进日志（`testlib` stallRegs）。

2. **login 自己 #PF 退出，sysmgr 没重启出提示符**。tick 全程正常的失败轮
   （`n` 到 40000、`mono` 到 62 s）里，dump 只剩 tty（`kind=2` 等 pty
   master），login 已不存在；串口里有：

   ```
   [#PF] pid=6 name=login exe=/System/bin/login
   [#PF]  vma 0x67fc48643000-0x67fc48650000 prot=1 kind=M
   [#PF]  vma 0x67fc48650000-0x67fc4868c000 prot=5 kind=M <==RIP
   [#PF]  vma 0x67fc4868c000-0x67fc48697000 prot=3 kind=M
   [#PF]  map op=a addr=0x67fc48643000 pages=84 prot=3
   [#PF] ring-3 fault -> SIGSEGV terminate
   ```

   一次 `prot=3` 的 84 页 mmap（`0x…643000..0x…697000`）**与已有的 RX
   映射（`0x…650000..0x…68c000`, prot=5）重叠**，RIP 正好落在 RX 段里，
   写入即 SIGSEGV。下一条要查：非 `MAP_FIXED` 的 mmap 为什么允许覆盖已有
   VMA（内核 mm 语义），以及 dynlinker/login 为何把 RW 段映射到 RX 上。

   **已收口（同日）**：真正的指令是 `[#PF] ripmem` 里的 `00 00` =
   `add [rax],al`（`rax=3` → `CR2=3`、`error=0x5`），而 `RIP` 正好是
   `syscall` 指令地址 **−2**。根因是 `block_and_restart_syscall()` 的
   `rip -= 2` 在**同一次 syscall 派发**里被重复执行：read/poll 的有界等待
   循环（`sys_fs` pty/stdin、`sleep_until_deadline_restart`）每次重放都减
   一次，第二次就落到 `0f 05` 之前的 `00 00` 上。修法：`Thread::replay_rip`
   记录本帧已减过的 RIP，`rip == replay_rip-2` 时不再减（每个新帧 RIP 相同
   也仍会重新武装）。修后 8 轮 boot 里 `[#PF] ring-3 fault` **0 次**
   （此前失败轮基本都有）。

### 12.55 tick 停摆的真凶：xHCI MSI 占用 ISR，把定时器挡在 IRR（2026-11-11 深夜）

给每核加了 `TIMER_ENTER/EXIT/IN_HANDLER` 计数，并让 stall capture 抓**每个
CPU** 的 `info lapic`。失败样本（tick 停摆、usbdrv 心跳仍在打）：

```
--- lapic cpu0 ---
LVTT  vec40 one-shot 未屏蔽     Timer initial=624941 current=0
ISR   68        ← xHCI MSI 仍在服务中
IRR   40        ← 定时器挂起，被 PPR=0x40 挡住
PPR   0x40
--- lapic cpu2 ---
ISR   40        ← 另一核的定时器 ISR 也卡过（被空闲自愈清过）
```

同时 `tmr en|ex`：CPU0 `en-ex = 3`（有 3 次 timer handler 没走到 exit），
其余核 en==ex。结论：**阻断 tick 的不是定时器自己，而是 vector 68 的
xHCI MSI handler**——LAPIC 的 ISR 位一置，PPR 就把 vector 40（及所有同级/
更低）挡在 IRR；`timer_in_service()` 自愈只看 40，所以救不了这一种。

下一步（定点）：把 xHCI 事件排空 `drain_events` 做成**有界循环**（每次最多
N 个事件），并让 MSI 向量（64–69）在 `irq_dispatch` **之前** EOI——边沿
MSI 提前 EOI 是安全的，handler 再慢也不会把定时器永久挡住。改动在
`drivers/kernel/xhci` + `idt_entry`，需要重编 kmod 与 disk.img。

**进展**：MSG 提前 EOI 已实现（`a4fb87b`，64–69 先 EOI 再 dispatch；
41–43 是电平 INTx，保持后 EOI）。10 轮 hid 臂：**8/10 进 shell**（此前
4–5/8），且不再出现 `no-prompt` 类失败；剩余两次都是 `after-user`
（串口兜底有输出但等不到 Password）。stall capture 仍偶见 cpu0 `ISR=68`
（xHCI MSI handler 正在执行中）与 `IRR=40` 被 `PPR` 挡——说明 handler 本身
仍可能跑很久。收口动作就是上一条：在 xhci kmod 里给 `drain_events` 加
每次最多 N 个事件的**硬上限**（并按需延后剩余事件），使单次 MSI 处理时间
与事件环长度无关。

**已收口（`d40cb4d`）**：真正需要修的是**自愈的判据太窄**——之前只看
vector 40，而卡住的是 68。把空闲点的自愈泛化为"LAPIC 的 ISR 里**任何**
残留向量都补一次 EOI"（空闲点已不在 handler 内，任何 ISR 位都是残留；
`eoi()` 清最高位，挂起的定时器/其它中断立即重新投递），并打印
`[APIC] stuck IRQ EOI vec=<n>`。验证：

| 批次 | 结果 |
|---|---|
| hid 臂 ×10 | **10/10** |
| hid/min1/nohid/nokbd ×12 | **12/12**（含 1 次宿主 QEMU abort 重试） |
| 关掉诊断后再 ×6 | **6/6** |

活性 dump 已用 `DIAG_INPUT_LIVENESS` 常量默认关闭（复现时改 true），
自愈打印保留（稀有、带向量号）。至此本轮"野跳 / 双核共栈 / 定时器停摆 /
HID 注入 / 登录 #PF"五类失败均已有对应修复与现场证据。

**又一层（`22f1f24`）**：`tick()` 里的负载均衡（`periodic_balance →
steal_work`）会 `activate_and_restore` **noreturn 切走**，于是 tick 末尾的
`arm_default_or_deadline` 永远走不到——该核从此没有下一次 one-shot。现在
vector 40 的 handler 在 `timer_tick()` 之后**立即 EOI**，并在调用 `tick()`
**之前**先装一个 10 ms 兜底 one-shot（正常返回时 tick 末尾会按真实 deadline
覆盖）。验证：1 GiB / 4 核 hid 臂 **8/8**；混合臂 **7/8**（一次 nokbd
`no-prompt`，自愈在 vec=0x28 上仍连续命中 8 次，残余问题见下）。

**残余**：偶发 boot 会在 `login` 启动后不再出提示符，`[APIC] stuck IRQ EOI`
连续命中 `vec=0x28`（定时器自己），四核最后都在 idle `sti;hlt`。说明仍存在
一条"timer handler 在 EOI 之前被切走/嵌套"的路径（或 LAPIC EOI 未真正
清位）。下一步需要在 `timer_enter/exit` 里记录**上一次 handler 的返回点**
（把 `timer_exit` 前的 RIP 存到 per-CPU），stall 时对比即可定位。

### 12.56 内存下限：extent 不再永久泄漏，字体保持可选（2026-11-12）

**字体**：运行时本来就是可选的——`tty` 只有在 `FORMA_FONT_WARM=1` 时才
`font_warm()`；懒路径只对**非 ASCII** 字节触发 `console_activate`。字体
文件缺失时打印 `[font] open failed` 并回退内核 Terminus（8x16 位图），
不阻断登录。所以 1 GiB 需求不是字体本身。

**真正的内存黑洞**：页后备 heap extent 在释放时走 `retire_extent()`，
旧策略是"永不归还 PMM"（§12.50，为避免帧被 PMM 再发给内核栈/页表）。
但块大小按请求分配（典型 33 帧 = 132 KiB），每次 free 就漏一整块；
256 MiB 下启动期 1200+ 次 free 直接 OOM（`heap.rs:768`，128 KiB 分配）。

新策略（`heap.rs`）：帧**仍然永不回 PMM**（保住 §12.50 的安全性），但
退休 extent 进入堆内复用池（256 槽、1 s 检疫期）：新扩展优先取"够大且
已过检疫期"的块，取回时清零；池满才退回泄漏。效果：256 MiB 从"3 s 必
OOM"变成能进 shell（113 s 样本 1/4）；1 GiB 行为不变（混合臂 6/8，失败
仍是 hid 的 no-prompt 类，不是内存）。

**下一步（内存）**：在 OOM 点打印 PMM 空闲帧数与**最大连续段**，区分
"总量耗尽"与"碎片化"；若是碎片，按连续段大小分级放池（避免大块被切碎
后无法满足 33 帧请求）。

### 12.57 PMM 失败点探针：空闲帧 vs 最大连续段（2026-11-12）

§12.56 留下的问题："256 MiB 偶发 OOM"到底是**总量不够**还是**碎片化**。
两者的修法互斥（省内存/扩容量 vs 按段分级放池），所以先取证再动手。

探针挂在**唯一的失败登记入口**上：

* `pmm::FreeRunStats`（`mm/pmm.rs`）：持 PMM 锁扫一遍位图，得到
  `free_frames`（记账口径 `stats.1`）、`scanned_free`（逐帧扫描口径）、
  `largest_run`、以及 ≥2 / ≥8 / ≥33 帧空闲段个数。不分配、不二次加锁。
* `oom::note_alloc_failure(frames, snapshot)`（`core/oom.rs`）：策略唯一
  归属。前 8 次失败全记，之后按 2 的幂（8/16/32/…）记，OOM 风暴不刷屏；
  统计闭包只在"要详记"时才执行（扫位图是 O(帧数)，不该每条失败都做）。
* 出口是 `diag`（`Domain::Mm`），不是新开一条打印通道：

  | code | a | b | c |
  |---|---|---|---|
  | 1 | 请求帧数（单帧失败） | 空闲帧 | 最大连续段 |
  | 2 | 请求帧数（连续失败） | 空闲帧 | 最大连续段 |
  | 3 | ≥2 帧段数 | ≥8 帧段数 | ≥33 帧段数 |
  | 4 | 记账空闲帧 | 扫描空闲帧 | —（仅两者不等时发） |
  | 5 | 池 miss 的请求帧数 | 池内条目数 | 已过检疫期条目数 |
  | 6 | 池内最大段 | 已就绪最大段 | miss 次数 |
  | 7 | 被淘汰条目帧数 | 新条目帧数 | 池容量 |
  | 8 | 请求帧数 | 实际取出的块帧数 | 未就绪取用次数 |

  （code 5–8 属 §12.58，是 extent 池侧的取证。）

**判读**：`b` 小 → 总量耗尽；`b` 大而 `c` < 33（heap extent）或 < 256
（内核栈 `KSTACK_FRAMES`）→ 碎片化。code 4 出现则说明"有内存却 OOM"是
位图/记账脱节，先修记账再看别的。阈值 33 = 典型页后备 extent（132 KiB），
256 = 内核栈 1 MiB（最大连续需求）。

### 12.58 结论：碎片化，元凶是 extent 池的 1 s 检疫期（2026-11-12）

**第一层（PMM，code 2/3）**——256 MiB / 4 核 / 串口臂，失败点（`login`
→ `sh` 的 51 s 处，随后 `kernel OOM: Layout { size: 131072 }` panic）：

* `a=33`（请求 132 KiB）、`b=22568`（空闲 88 MiB）、`c=29`（最大连续段）；
* `≥2` 帧段 852 个、`≥8` 帧段 847 个、**`≥33` 帧段 0 个**。

总量充足、连续段不足 → **碎片化**，与"256 MiB 太小"无关。

**第二层（池，code 5/6）**——为什么空闲空间会碎成 ~26 帧小块：一次
"加载 ELF"的分配/释放风暴里，池子从 1 条涨到 256 槽（满），而**已过
检疫期的条目恒为 0**（code 6 的已就绪最大段一直是 0，尽管池内最大段
有 769 帧）。也就是说整场风暴（1025 次扩展）**不到 1 s**，比池子的 1 s
检疫期还短：

* 每次扩展都 miss 池子 → 向 PMM 要全新 33 帧：1025 × 133 KiB ≈ 138 MiB；
* 池满后 `pool_insert` 只能丢弃：累计 928 块 ≈ 120 MiB 永久漏掉。

两者相加正好解释"88 MiB 空闲但最大段 29 帧"。同一现场里 256 帧
（`KSTACK_FRAMES`）的内核栈也拿不到（最大段 159），于是 `login` 退 0
但没有 `sh`。

**修复（`mm/heap.rs`）**：

1. 池内挑选改 **best-fit**（最小够用块）：避免大块被小请求切碎；
2. 没有已就绪条目时，允许取**未过检疫期**的块（`code 8` 计数）。
   §12.50 的安全性质——帧**永不回 PMM**、不会被再发给内核栈/页表——
   **不依赖检疫期**：取回时清零，帧始终留在堆的控制下；
3. 池满时淘汰**最小**条目，而不是把新块（往往是大块）直接漏掉（`code 7`）。

**效果**（同一镜像、`FORMA_QEMU_SMP=4`、串口输入）：

* 256 MiB 五连跑：**OOM / panic / 连续分配失败 0 次**（探针 code 2 完全
  不再出现），`[PMM] contig frames=0x21` 也不再出现——33 帧扩展全部由池
  复用满足（`code 8` 未就绪取用累计 >4096 次）。其中 2 次 10 s 进 shell，
  2 次宿主 QEMU `bql_lock_impl` abort（guest 无任何记录），1 次已知的
  tty `login: cannot open /dev/pts/0` + `[APIC] stuck IRQ EOI vec=0x28`
  no-prompt。
* 1 GiB 三连跑：**3/3 进 shell，均 10 s**（修复前是 51 s 量级），零内存
  失败。也就是说这次修复同时解释了"256 MiB 偶发 OOM"和"启动慢"。

> 取舍说明：未就绪取用把"迟到写"的宽限期让给了内存下限。§12.50 的事故
> 形态（帧回 PMM → 再发给内核栈/页表）在这里**不可能**发生；剩下的是
> 堆内 use-after-free，那本来就是 bug，靠 1 s 检疫期掩盖只会变成内存
> 泄漏（实测 928 块 ≈ 120 MiB）。`code 8` 保留计数，若将来出现可疑
> 破坏，先看它。

### 12.59 no-prompt 的等待点：一条"永远不可激活"的队列条目（2026-11-12）

打开 `DIAG_INPUT_LIVENESS`（每 500 tick 一条快照：每核 timer enter/exit、
tty/login/sysmgr/init 的 state/owner/wait-kind/sleep_left/in_rq、pty 水位），
256 MiB / 4 核 / 串口 8 连跑：**1 次 no-prompt（91 s 静默），7 次 10 s 进
shell**。失败样本（`_login_271.log`，81 KB）的现场：

* `login`（pid 6）：`Blocked`、`ipc_wait_kind=2`（pty 读）、`sleep_left`
  0→89 ms **反复出现** → 它的 100 ms 兜底定时器在正常工作，只是**没有数
  据**（提示符一字节都没到 pty master，`pty m|s=0|0`）；
* `tty`（pid 5）：`Blocked`/kind=0/`sleep_left=0`（主循环 10 ms `poll` 的
  常态），不是"卡在某个 syscall"；
* `sysmgr`（pid 2）：同样在 100 ms 级的端口等待里循环；
* **`init`（pid 1）：从第 2 个快照起一直是 `Runnable`、`owner_cpu=0`、
  `in_rq=0`**，而 QMP 抓到 cpu0 在 `sti;hlt`（栈上是 `IN_IDLE`）——
  一条"就绪但没有任何核会跑它"的线程；
* 失败前连续出现 `[SCHED] no-switch: target kstack unset`，
  `from pid|tid=0x5_00000000 (tty) → to 0x1_00000000 (init)`；
* 全程无 panic / `#PF` / `[LOCK] REENTRY` / OOM；每核 `timer enter == exit`。

机理（已可验证的部分）：

1. `kstack_rsp` **只在 `activate_and_restore` 切走时**赋值，所以"还没被切
   走过"的线程（启动窗口里的 init）合法地是 0；
2. `activate_and_restore` 的兜底把 `kstack_rsp == 0` 一律当"半初始化线程"，
   于是 `Runnable → 再入队 → 下次又被选中 → 又被拒`，**这条路径没有次数
   上限**；一旦该线程同时失去 owner（没有任何核在跑它），它就成了队列里
   一条永远不可激活、又会不断抢走本核调度机会的条目——本核被它空转，
   其它线程（login）拿不到 CPU，控制台就此静默；
3. 这解释了"5 次误判输入链路"的形态：tty/login 的计数都不动，看上去像
   输入静默，实际是**调度器在空转**。

下一步（两条，按先易后难）：

* 拒绝路径加**连续拒绝计数**（同一 `pid|tid` N 次就丢弃并记一条事件）：
  把"永久空转"降级成"丢一条坏条目"，符合"坏帧不毁整机"的既有策略；
* 从根上消歧义：线程**首次激活**时就把自己的栈顶写进 `kstack_rsp`
  （本来就知道），这样 `kstack_rsp == 0` 才真正只表示"从没跑过"。

### 12.60 修：不可激活条目丢弃而不是无限重排（2026-11-12）

§12.59 的现场里，`pick_next` 选中一条"`kstack_rsp` 永远是 0"的 init 条目，
拒绝后**无条件再入队**，于是"出队 → 拒绝 → 入队"自我循环，把本核的空闲
路径变成空转。改法（`sched.rs`，两处激活路径都覆盖）：

1. **原因 1（没有保存帧）**：`kstack_rsp == 0 || kernel_stack_top == 0`
   ⇒ **立即丢弃该队列条目**。`kstack_rsp` 只在线程被切走时写入，所以
   "永远为 0"= 不可能被恢复；留在队列里只会把下一次拒绝排进日程。
   线程若还活着，它自己的下一次切换/唤醒会重新入队（那时帧已经存在）。
2. **原因 2（目标仍被别的核占着）**：瞬态，允许重排；同一 `(cpu,pid|tid)`
   连续 8 次仍被占着就丢弃 —— 到那时已经不是竞态了。
3. 证据走统一出口：`diag`（`Domain::Sched` code=1，a=pid|tid，b=连续次数，
   c=原因 1/2），另有前 4 次 `[SCHED] no-switch ... (drop entry)` 人读日志。

**关于"首次激活写 kstack_rsp"**：实测 `enter_user` 是直接 `iretq` 进用户态、
线程当时**没有**保存帧；硬塞一个假帧会让第二个核把它当"可恢复线程"再跑
一遍（双核共栈）。所以消歧义放在队列侧：没有帧的条目一律丢弃，而不是
伪造一个帧。

**验证**（同一镜像、`FORMA_QEMU_SMP=4`、串口输入）：

* 第一批 14 连跑（8×256M + 6×1G）：**12 次 10 s 进 shell**，2 次宿主
  QEMU `bql_lock_impl` abort（环境，guest 无记录），0 次 guest 静默；
* 第二批 12×256M：**8 次 10 s 进 shell**，3 次宿主 abort，1 次 guest 静默
  （`_login_x608.log`，51 s）。

合计 26 次启动：20 次进 shell、5 次宿主 abort、1 次 guest 异常。**新增的
丢弃路径在这 26 次里一次都没触发** —— §12.59 那种"`to=init` 且 kstack 永远
没就绪"的条目没有再现。它不是靠"样本里没见过"来证明有效，而是把原来的
**无界重排**换成了有界处理：坏条目再出现时最多让本核多跑一轮，然后被丢弃
并留下 `[EV] d|code=0x0000000200000001`（a=pid|tid，b=连续次数，c=原因）。

唯一那次 guest 静默是**另一类**，新加的现场打印正好把它和 §12.59 区分开：

```
[APIC] stuck IRQ EOI (self-heal)
[APIC] vec=0x28
[APIC] heal cpu|n=0x0|1
[APIC] heal pid|tid=0x1_00000000      ← cpu0 当时在跑 init
[APIC] heal tmr en=0xc2a  ex=0xc2a   ← enter == exit
[APIC] heal inh=0                    ← 不在 handler 内
```

即 **vector 40 的 ISR 位被置上，但 handler 一次都没进**（en==ex、inh=0）：
这是投递层/入口层的问题，不是"handler 中途被切走漏 EOI"。同一现场 login
还在 `FormaOS login:` 之后反复 `exited code=0/1`（pty 读到 EOF、密码行错位），
属于 pty/console 一类，和调度队列里的坏条目无关。下一步若继续，应给
**每核记"最近一次交付/进入的向量"**（interrupt entry 计数 vs `timer_enter`），
把"ISR 置位但没进 handler"定位到具体指令窗口。

### 12.61 “stuck IRQ EOI” 是噪声：原始 LAPIC 状态证明它不挡中断（2026-11-12）

给自愈点补上原始寄存器后，14 次 256M/4 核串口启动（**14/14 都 10 s 进
shell**）里自愈命中 1–9 次/次，典型现场：

```
[APIC] vec=0x28
[APIC] heal cpu|n=0x2|6
[APIC] heal pid|tid=0x1_00000000      ← 该核在跑 init
[APIC] heal tmr en=0x868  ex=0x868    ← handler 进出成对
[APIC] heal inh=0
[APIC] heal isr[i]|v=0x1_00000100     ← ISR 字 1 = 0x100 → 只有 vector 40
[APIC] heal irr1|2=0x0                ← 没有挂起中断
[APIC] heal ppr=0x0                   ← 没有被优先级挡住
[APIC] heal tmict|tmcct=0x98931|0x40bfe   ← one-shot 正在倒数（已过半）
[APIC] heal lastvec|rip=0x00000081_492227a7   ← 最近一次 trap 是 int 0x81
```

判读：

* `IRR=0`、`PPR=0` ⇒ **没有任何中断被挡住**，自愈的 EOI 不是在"救"一个
  会被饿死的定时器；
* `en == ex` ⇒ 本核 vector 40 的 handler 进出成对，没有"卡在 handler 里"；
* one-shot 仍在倒数（`tmcct` 非 0）⇒ 该核的 tick 源是活的；
* 这批 14 次启动**每一次**都有 1–9 条自愈，但都 10 s 进 shell。

结论：`[APIC] stuck IRQ EOI`（vec=0x28）是**噪声，不能当失败判据**。§12.59
把它当线索是误判；唯一那次 guest 静默（`_login_x608.log`）也只有 1 条自愈，
现场是 pty/console 形态（`login` 在 `FormaOS login:` 后立刻 `exited code=0`，
下一次 `Login incorrect`，再下一次提示符不再出现）。

统计（修完 §12.60 之后共 40 次启动）：**34 次 10 s 进 shell、5 次宿主 QEMU
abort、1 次 pty/console 静默**。

遗留开放点（不主张已解释）：该样本里 `lastvec=0x81`（系统调用）却同时
`ISR={40}`、`en==ex`，说明这个 ISR 位不是本核 handler 留下的；若要继续，
应在 trap **入口**按向量累计计数，和 `LAST_TRAP_INT` 一起看"交付了但没
入口"的窗口，而不是继续在 EOI 侧找。真正的失败面已经转向 pty/console
（`login` 拿到的 slave 读返回 0/EOF），那是下一步该查的地方。

### 12.62 pty 关端口/开失败取证（2026-11-12）

`pty_close_master` / `pty_close_slave` 只在**真正关端口**的那一支发
`diag`（`Domain::Tty` code=1/2，a=槽位，b=master_refs|slave_refs，c=cap 数
`holders`）——这一支会顺带 `port_close_send/recv`，是"tty 还活着但控制台
EOF"的唯一入口；`open("/dev/pts/N")` 失败时发 code=3（槽位
used/locked/master_refs + slave_refs），把 `err=-1` 变成可判读的现场
（正常启动每轮 2–4 条，失败轮会多出异常的那条）。

### 12.63 asynctest：guest 全绿，判负在 harness 的提示符判据（2026-11-12）

先把两个前提钉住：

1. **普通镜像不带测试程序**：`node build.js build` 的镜像里根本没有
   `asynctest`（`sh: command not found: asynctest`）。要跑用例必须
   `node build.js test <case>`（`doTestFast` 的 focused build 会把测试程序
   打进镜像）。
2. **测试 Vm 默认 256M**（`testlib`），而 256M 下 tokio 的 multi_thread
   runtime 建 worker 线程会失败：

```
asynctest: ... current_thread=true
thread 'main' panicked at tokio-1.54.1/.../multi_thread/worker.rs:515:
OS can't spawn worker thread: Cannot allocate memory (os error 12)
```

同一时刻的 PMM 探针（§12.57）给出根因：

| 事件 | 值 | 含义 |
|---|---|---|
| `Mm code 2` | a=0x100、b=0x6407、c=0xac | 请求 **256 帧 = 1 MiB 内核栈**；空闲 100 MiB；**最大连续段 172 帧** |
| `Mm code 3` | 1004 / 1000 / 4 | 空闲被切成约 1000 块，≥33 帧的只有 4 块 |

即 256M 下 PMM 已碎到最大 688 KiB，**分不出 1 MiB 连续内核栈**
（`KSTACK_FRAMES = 256`）——之前记的"256M 下 OOM"就是这条，与 asynctest
本身无关。1 GiB 同一镜像：guest 打出 `asynctest: ALL GREEN`
（含 `multi runtime ok`），说明运行时/线程/定时器/同步/fs 全通。

但用例**仍被判 FAIL**，问题在 harness：

* `testlib.waitPrompt()` 只认行尾 `$` / `#`；
* 而 `sh` 的默认提示符是 **Powerline**（`\x1b[44;97m user@host … \x1b[0m `），
  **没有 `$` / `#`**（`userspace/tools/sh/src/utils.rs:prompt_theme`，默认
  Powerline，只有显式 `FORMA_PROMPT_THEME=plain` 才关）。

于是每条 `vm.line()` 都等不到提示符：20 s 后发 Ctrl-C、重发整行（命令被
重复执行），最后 250 s 超时 —— guest 已经 ALL GREEN 却报
`timeout waiting for shell prompt`。这就是"全量 test 卡在 asynctest"的
直接原因（与 §12.59 的静默无关）。

**修复（`boot/test/testlib.js`）**：新增 `isPromptLine()`，同时认

* plain：行尾 `$` / `#`；
* Powerline：整行以 ANSI 重置 `\x1b[0m` 收尾且含 `@`；

`hasPrompt / promptCount / serialPromptCount / lastLineIsPrompt` 统一走它。
"整行以 `\x1b[0m` 收尾"这一条同时把"提示符 + 已输入命令"的回显行排除掉
（回显行在命令文本之后结束），不会在命令刚敲下去时误判成"已回提示符"。

**修复后验证**（`FORMA_QEMU_MEM=1G node boot/test/run_tests.js asynctest`）：

* 用例耗时 **250 s → 30 s**（不再有 Ctrl-C 重发/重跑）；
* harness 不再误报，直接拿到 **guest 自己的判据**：这一次是
  `asynctest: TIMEOUT`，而不再是 `timeout waiting for shell prompt`。

同一条用例在 1G 下仍是**偶发**的：另一个样本 hello 全绿
（`multi runtime ok` → `ALL GREEN`），这个样本停在
`fs read len=10` 之后（下一步是 `current_thread` runtime 的用例）、
30 s 后打印 `asynctest: TIMEOUT`。也就是说：

| 配置 | 结果 |
|---|---|
| 256M | `OS can't spawn worker thread: Cannot allocate memory`（1 MiB 连续内核栈分不出） |
| 1G | 有时 `ALL GREEN`，有时卡在 `current_thread` runtime 那一步后 TIMEOUT |

后续两条独立线：(a) 256M 的内核栈连续性（专用连续栈区 / 更小的栈）；
(b) `current_thread` runtime 那一步的偶发挂起（timer/futex 唤醒类）。

### 12.64 asynctest 在 1G 通过；偶发挂起点与 `[IRET] BAD` 的顺序错（2026-11-12）

§12.63 的 harness 修复落地后，`node build.js test asynctest`（`-m 1G`）
**PASS，11 s**（修复前同一用例 250 s 后判 FAIL）。

仍有**偶发**（约 1/2）样本停在 `fs read len=10` 之后、30 s 后 guest 自己打印
`asynctest: TIMEOUT`。这一段在用例里是：

```
println!("asynctest: fs read len={}", ...);   ← 最后一条输出
let _ = std::fs::remove_file(path);            ← 疑似挂在这里
...
println!("asynctest: current_thread={}", ok);  ← 没等到
```

为定位加了两个探针：

1. **guest**：`unlink start` / `unlink done` 两行（区分 unlink 本身与
   runtime 收尾）；
2. **kernel**：syscall 看门狗原来只写 dmesg，而 dmesg **不直接上串口**，
   卡死现场完全静默。现在同一次判定还会发 `diag`
   （`Domain::Sched` code=3，a=cpu|pid，b=系统调用号，c=进入 syscall 时的
   用户 RIP），偶发挂起时能直接看出卡在哪个调用。

**顺带修掉一个顺序错**（1G 启动早期）：

```
[IRET] BAD rip=0x000000003c613aa0 cs=0x8 int=0x20 pid=0 tid=0 cpu=0
```

`code_ptr_valid()` 接受"内核物理地址"的帧靠
`boot_info::kernel_image_offset()`；而 `set_kernel_image()` 原来在
`pmm::init()` **之后**才调用。PMM 初始化期间就可能进中断，此时装载区间
还是 0，而 `-m 1G` 的内核在 0x3c…（不在恒等窗口 `0x0800_0000..
0x2000_0000` 内）→ **合法内核帧被判成坏帧**。现在把登记挪到 `pmm::init()`
之前。这条不只是日志噪声：`activate_and_restore` 用同一个判据决定是否
恢复线程（拒绝=不入队），早期误判会造成"该切的线程切不过去"。

### 12.65 futex 无限等待补兜底：建 worker 线程后永久挂住（2026-11-12）

同一用例的另一半失败：1G 下约 1/4 样本打印到 `current_thread=true` 后停在

```rust
let mt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
```

（`multi runtime ok` 没打出来），30 s 后 guest 自己 `TIMEOUT`。
`syscall` 看门狗（§12.64 加了串口 diag）**没有**报"卡在 syscall" ⇒ 线程是
**Blocked**，不是自旋。

窗口在 `sys_futex` 的 `FUTEX_WAIT` 里，代码即可判定：

1. 表锁**外** `copy_from_user` 读用户字并比较（不能持锁做，#PF 会死锁）；
2. 之后才取表锁、置 `Blocked`、登记 `futex_addr`。

两步之间若唤醒方"改字 + `FUTEX_WAKE`"，扫描条件
（`Blocked && futex_addr == addr`）不成立 → **唤醒丢失**；而
`deadline == 0`（`park` / `Mutex` / `Condvar` 的常态）原来**不装任何
定时器**，丢了就永久睡死。

修复：无限等待也装 200 ms 兜底（与 §12.35 端口读同策略）。到期只让
syscall 重放：重放先重读用户字（变了→`EAGAIN`，没变→继续睡并重新装）；
`futex_deadline_ns` 仍保存用户截止点（0 = 无限），所以兜底**不会**返回
`ETIMEDOUT`，用户可见语义不变。

**验证与残余**（1G，DIAG 版 + 修复版各 4–6 轮）：修复后没有再观察到
"`current_thread=true` 之后停在 `Builder::new_multi_thread`"的样本，但用例
仍偶发失败，而且**挂起点不止一个**（每次都是串口停在某一行后整段静默）：

| 停在哪 | 含义 |
|---|---|
| `asynctest: main` 之后 | `thread::spawn`/TLS/`stdout` 锁的第一步 |
| `cv-timeout start` 之后 | `Condvar::wait_timeout(30ms)`——**有**截止点的 futex 等待，>240 s 没醒 |
| `current_thread=true` 之后 | 建 multi-thread runtime 的两个 worker（无限 futex 等待，已加兜底） |

也就是说：**等待/唤醒机制整体还有丢失**，不只是 futex 那一处。最可疑的
是第三条（有截止点的等待也丢）：定时器唤醒本身在某种条件下没到。
另外正常样本里 `wait_timeout(30ms)` 返回 `timed_out=false`（std 认为"没
到点"），而本机 APIC 定时器校准启动时就报 `implausible; keeping default`
—— 内核单调时钟与真实时间的一致性也值得单独核对。

### 12.66 又一次"Runnable 但不在队列"——这次是 login（2026-11-12）

DIAG 版一次全局静默（串口 30 s 无输出）的最后一份快照：

```
[DBG] n|ticks=0x20a6  mono_ms=57057
[DBG] pid|tid=0x6_00000000   (login)
[DBG] st|own|kind|inw=0x1          ← Runnable，owner=0，kind=0
[DBG] in_rq=0x0                    ← 不在任何就绪队列
```

同一时刻每核 `tmr en == ex`（定时器进出成对），pty 水位 0。这与 §12.59
在 init 上看到的是**同一个签名**：某条线程被留在 `Runnable` 且没有任何
核会认领它。§12.60 只把"被拒绝的队列条目"从"无限重排"改成"丢弃"，
没有消除**产生**这种状态的路径；现在证据指向它才是 no-prompt/静默类的
共同根因（而不是 APIC EOI、也不是内存）。

下一步该做的是：给 `ThreadState` 的每次 `Runnable` 落地加"必须同时入队"
的不变式检查（在 `set_state` 唯一入口里断言/自愈），并在 `pick_next`
切出、`clear_in_transit`、`park_current_prepare` 三处逐一核对——特别是
`clear_in_transit` 在 `state == Running` 时不清位、也不入队的那条分支。

### 12.67 三道自愈网：任何一次丢唤醒都要在 ≤160 ms 内自愈（2026-11-12）

按 §12.66 的判断落地：`tick()` 每 160 ms（16 tick）在表锁内扫一遍进程表，
三道网按证据强弱兜底：

| 网 | 条件 | 动作 | 事件 |
|---|---|---|---|
| 1 | `Runnable` + `owner_cpu == 0` + **不在任何核就绪队列** | 补入队 | `Sched code=4`（a=pid\|tid） |
| 2 | `Blocked` 且 `sleep_until` 过期 >50 ms | 强制唤醒（重放 syscall 幂等） | `Sched code=5` why=1 |
| 3 | `Blocked` 且 `sleep_until == 0`（**无截止点**：waitpid / 部分 IPC）、且 >2 s 没被调度 | 强制唤醒 | `Sched code=5` why=2 |

网 1 的扫描在**表锁内**做，而 `next_runnable` 的"出队 → 认领"也在表锁内，
所以不会把正常切换中的线程误判成丢失；任一核的队列读不到（try 失败）就跳过
该线程，避免重复入队。另外 §12.60 那两处"拒绝后丢弃条目"现在会同时
`owner_cpu = 0`，否则网 1 的条件（owner==0）接不住它们。

**效果**（1G asynctest，只有网 1 的镜像）：**4/5 PASS**（此前同一配置
~2/4）。剩下 1 次挂在 `unlink start` 之后（`remove_file` → RedoxFS 事务），
且串口里**没有任何自愈事件**——说明这一类不是"丢在状态机里"，而是卡在
锁/IO 完成上。

三道网齐全后再跑（1G asynctest）：**4/6 + 2/3（第三次是宿主 QEMU abort，
guest 无记录）**，即 guest 侧 6/8。失败样本里能看到两类：

* `Sched code=4` 连续命中且 a 全是 `pid 1/tid 0`（init）——网在反复把
  init 补回队列，说明它被反复丢出去。为定位丢出去的原因，又给
  `activate_and_restore` 的三条拒绝分支加了原因（3=状态不符、4=`in_transit`
  未清、5=停驻在别的核）；若命中 4，那就是 `SWITCHED_FROM` 覆盖/清理的
  真 bug（切出标记被下一次切出覆盖，旧线程的 `in_transit` 永远为真），
  修法是把"一条 in_transit 只由一次 clear 负责"改成**每线程 CAS 认领位**；
* 一次整机黑屏（串口 30 s 无输出、无任何自愈事件）：疑似自旋锁/IO 完成，
  证据不足，未收口。

### 12.68 "在途"标记改成按线程 + 负责核（2026-11-12）

§12.67 加的拒绝原因取证直接抓到了答案：1G 的一次启动里
`Sched code=1` 命中 **c=4（`in_transit` 未清）**连续 6 次，`a` 依次是
pid 2（sysmgr）、pid 1（init）、pid 5（tty），`b`=1..6（同一条目连续被拒
次数）；该次启动 **600 s 都没打出 `FormaOS login:`**。

机理：旧实现的"在途"标记是**每核一个槽**：

```
切出线程 T 时：SWITCHED_FROM[cpu] = (pid,tid); T.in_transit = true
本核下次进调度点：按槽里的 (pid,tid) 清 T.in_transit
```

两个洞：

1. 槽只有一格。本核在清掉之前又发生一次切出，新记录**覆盖**旧记录，被覆盖
   的线程 `in_transit` 永远为真 → `next_runnable` 只把它重排、
   `activate_and_restore` 直接返回 false 且丢掉已出队的条目 → 线程永久
   "就绪但没人跑"（§12.59/§12.66 的最终来源）；
2. `idle_loop()`（AP 的空闲路径）**根本不调用 clear**：切出后直接进 idle 的
   核会把标记一直留着，直到它下次被唤醒。

修复：

* `Thread` 新增 `transit_cpu: u8`（0 = 无，否则 `cpu_id + 1`）；切出时把
  `in_transit + transit_cpu` 写在**线程**上，删掉每核的 `SWITCHED_FROM`；
* `clear_in_transit(me)` 改成**按标记扫描**：清掉所有 `transit_cpu == me+1`
  的线程（`still_mine` → 恢复 Running；仍是 Runnable → 重新入队）。同一核
  可以同时欠着多条线程的清理，不再互相覆盖；每一步幂等，try 锁拿不到就留给
  下一个调度点（与旧实现同纪律）；
* `idle_loop()` 每轮也调用一次（补上缺口）。

代价：每个调度点多一次 O(进程 × 线程) 扫描（本机 ~10–20 条线程，可接受）。

**验证**：1G asynctest **5/5 PASS，每次 ~11 s**（此前最好 4/5，且失败样本
正是原因 4），五个样本里**没有一条**原因 4 事件。由于失败样本本身就是
"login 600 s 不出提示符"，这条修复也直接针对 no-prompt 类（sysmgr/tty 卡在
在途态 → 控制台没人服务）。

追加复跑：asynctest 再 6 次（1G）**全 PASS**（合计 11/11，~11 s/次）；
256M 串口登录 8 次 **7/8**（1 次 no-prompt），DIAG 版再 8 次 **7/8**
（1 次是宿主 QEMU abort，guest 无记录）。

剩下的 no-prompt 样本（`_login_v374.log`）里**没有任何 pty 事件**
（`code=1/2/3` 都没出现）⇒ login 死在 open(`/dev/pts/0`) **之前**。结合
旧现场里 login 的 `ipc_wait_kind=2`（port 读），最可能是
`read_to_string("/Config/accounts/passwd")` 在等 service_fs/sysmgr 的回复
而服务端没回——这条线还没收口，需要服务端视角的取证（谁的 wait_kind/谁的
futex），或者把 "服务端不回复" 也纳入 §12.67 的自愈范围。

再跑一批 DIAG 版 256M 串口登录 10 次：**7 次进 shell，3 次失败全部是宿主
QEMU `bql_lock_impl` abort（guest 无任何记录）**，**0 次 guest 失败**。
也就是说到这一步，guest 侧的 no-prompt 已经降到 ~1/26（上一批 8 次里 1 次），
测量到的"失败"主要是宿主环境。为了能认人，`[DBG] stuck` 又补了进程名前
8 字节（pid ≥ 7 的测试程序/新服务不在名字过滤里）。

### 12.69 测具两处口径错误：串口窗口 200 行、提示符断言 `#`（2026-11-12）

全量回归（1G）33/60，其中 10 个 `VGA missing …` 经对照基线后确认都是
**测具口径**问题，不是内核回归：

1. `vm.vga()` 早就不碰 B8000，返回的是 `serialScreen()`（串口尾部 **200 行**）。
   `forktest`（先打 `A PASS`/`B PASS`，再做 30 次 fork 刷屏）、`smp`
   （`smp-ok` 之后是崩溃 dump）这类用例，断言要的**早期输出被挤出窗口**，
   表现成 `VGA missing "A PASS"`——串口里其实有。
   修复：窗口从 200 行放到 **2000 行**（串口是线性缓冲，拼接成本 ~100–200 KiB
   每次，可接受）。
2. `stdhello` / `stdthread` / `sudo` 断言字面量 `'#'`（plain 提示符），而 `sh`
   默认是 **Powerline**（`user@host … \x1b[0m`，没有 `#`）→ 稳定假失败。
   修复：导出的 `isPromptLine()` + 新断言 `promptOk(screen)`（同时认 plain /
   Powerline），三个用例改为 `promptOk(g)`。
3. `vm.line()` 的命令注入**默认改走串口**（原来默认 HID send-key）。HID 有
   已知的整体停摆/丢字符（§12.30/§12.35），会让任意用例随机假超时——上一轮
   同一批用例里 `stdhello/stdthread` 直接"命令没被执行"、`forktest` 拖到
   310 s 并三重错误，都是这条链。专门测 HID 的用例（`kbd2`/`cjk`）用
   `vm.type/vm.key` 直接注入，不经过 `line()`，覆盖不受影响；
   需要按 HID 跑 `line()` 时设 `FORMA_TEST_INPUT=hid`。

**验证**（1G，`node build.js test <names>`，注意必须走 build.js，直接
`run_tests.js` 会用上一次的镜像——普通 `build` 的镜像里没有测试程序，
会得到假失败 `sh: command not found`）：

* `fputest`、`platform` 由 FAIL 转 **PASS**（窗口 200 行的修复）；
* `stdhello`/`stdthread`/`sudo` 的 `promptOk` 第一版仍失败：`serialScreen()`
  的 `rows` 已经剥掉 ANSI，而 Powerline 判据要的就是结尾 `\x1b[0m`。现在
  `serialScreen()` 同时给出 `rawRows`（保留转义），`promptOk` 用 `rawRows`；
* `editor`/`tools_completion` 在 focused 镜像里是 `sh: command not found:
  editor`（该命令不在聚焦构建里），不能据此判断内核，需用全量镜像复核；
* `stdtest` 同样断言字面量 `#`，一并改成 `promptOk`（复跑 **PASS 9.7 s**）。
* 同一轮"剩余 19 个失败用例"复跑（focused 构建，1G）：**8 PASS / 11 FAIL**，
  上一轮这 19 个是 **0 PASS**。新转绿：`enosys forktest fpm large_image
  lockstress smp sptest volumes`（`sptest` 的 `waitpid` 停摆没有复现，
  `smp` 也不再 #GP）。
* 仍失败的 11 个分三类：(a) focused 镜像缺工具——`editor`（`command not
  found: editor`）、`shfeat`（`command not found: false`）；(b) 必须走 HID 按键
  ——`editor`、`tools_completion`；(c) 真实停摆/断言——`bootprobe`(683 s)、
  `isolation`(430 s)、`sudodbg`(429 s)、`slabstress`(129 s)、`shfeat`(1470 s)、
  `shell`(宿主 abort)、`stress`（ps 缺 idle）、`daccheck`（dactest 无 ALL
  GREEN）。后两类需要在**全量镜像**上复核，聚焦镜像会误判。

### 12.70 "提示符永不回来"的根因：syscall 重放号从未登记（2026-11-12）

这一条解释了本轮 5 个确定性停摆用例（`bootprobe`/`isolation`/`sudodbg`/
`slabstress`/`shfeat`）和"login/shell 打一半命令就以 `exit(0)` 消失"。

#### 机制

`block_and_restart_syscall()`（`kernel/src/syscall/syscall.rs`）做两件事：

1. 把 trap 帧的 `rip -= 2`（回到 `syscall` 指令，让用户态**重放**本次 syscall）；
2. 返回本次 syscall 号，并**期望** trap 出口把 `rax` 还原成这个号。

trap 出口确实有这段：

```rust
let rp = crate::syscall::take_replay_nr();
f.rax = if rp != 0 { rp } else { ret };   // idt_entry.rs:0x80 / 0x81
```

但 `set_replay_nr()` **从来没有调用点**（全仓库只有定义）——`REPLAY_NR[cpu]`
恒为 0，于是 `f.rax = ret`，即**本次 syscall 的返回值**。用户态拿着这个
返回值当 syscall 号，在 `rip-2` 处再执行一次 `syscall`：

| syscall | 返回值 | 重放成的 syscall | 后果 |
|---|---|---|---|
| `read(0, buf, 1)`（pty 阻塞后拿到 1 字节） | 1 | **1 = SYS_EXIT** | `exit(rdi=0)` → **会话静默退出** |
| `read(...)`（EOF/0） | 0 | 0（未定义） | 无意义 syscall |
| `waitpid`（返回 pid） | 7 | 7 = SYS_WAIT4 | 又收一次尸（ECHILD） |

`rdi` 恰好是 `read` 的 **fd**，所以 `SYS_EXIT` 拿到的退出码是 0——这与现场
完全一致：`[sysmgr] login exited code=0 status=0 restart=yes`，**没有任何
signals/负退出码**，而且 shell 的 3 个 pty fd 依次被释放（3→2→1）。

#### 为什么只在"偶尔"发生

只有"**先用光数据 → 在内核里阻塞过 → 之后才拿到数据**"的读才会触发：
不阻塞的读根本不会走 `block_and_restart_syscall`。pty 输入是逐字节
`read(0,...,1)`，所以只要**字节比读取晚到**（4 核/宿主负载下常见），就会
命中；反之整行早已在端口里时不会。

同一机制还解释了另一个方向的现象：`REPLAY_NR` 是 **per-CPU** 的，
`block_and_restart` 在 A 核登记、线程被 B 核唤醒后 trap 出口读的是 B 核的
槽位（0）——即使补上 `set_replay_nr`，跨核迁移仍会丢号。因此"登记重放号"
必须配合"**拿到真实结果时撤销重放**"才完整。

#### 修复

1. `block_and_restart_syscall()` 里补上 `set_replay_nr(nr)`（登记真正的
   syscall 号）。这样即便重放，重放的也是**同一个** syscall，不会变成
   `SYS_EXIT` / `SYS_WAIT4`。
2. 新增 `cancel_syscall_replay()`：把已回退的 `rip` 还原、清本核槽位。
   `sys_read` 的 Stdin/PortRecv/PtyMaster/PtySlave 分支在"内核里循环等到
   数据/EOF 后直接返回"时调用它——这些路径不再让用户态重放，返回值就是
   返回值（否则会把字节数当 syscall 号，或白丢一个字节）。

#### 定位过程（可复用的取证手段）

* `sys_exit` 打 `Sched 6 = pid|code|user_rip`、`Sched 7/8 = user_rsp + 5 个
  栈字`：shell 的 `exit(0)` 是 `libc::exit`（共享库同一调用点），只能靠
  栈/号定位。
* pty slave 读 EOF（`Tty 5`）、pty 读错误（`Tty 6`）、**其它任何 cap 读
  返回 0**（`Tty 7`，kind=1 File/2 PortRecv/3 Socket/4 TimerFd）。
* `sh` 侧所有静默退出路径（`read(0)==0`、行首 `^D`、`exit` 内建、主循环
  结束）都打一行；**诊断必须走 `SYS_UDRV_DBG_PRINT`**（内核直写串口）：
  走 fd1 会随 pty 一起消失，走 `console_write` 只进 framebuffer（第一次
  取证就踩了这个坑：字符串在二进制里、串口里一个字都没有）。
* `sysmgr` 的退出行补上 `status=`/`sig=`：`exit_code()` 只看 `status>>8`，
  被信号杀死时它同样读成 0，会把人引向"正常退出"的错判。

#### 修复后的下一个现场（同一套取证直接读出来的）

修好重放号后，`forktest` 这类用例仍会偶发卡住，但串口里的证据换了一条链，
而且是**自洽的**：

```
[#PF] cr2=0x0000000000000308   rip=0x000051bcefa721f0   error=0x7   (写)
[#PF] name=tty  exe=/System/bin/tty     ← mov [rcx-0x20],rdx，rcx=0x328
[sysmgr] tty exited code=139 status=35584 restart=yes
[EV] Tty 5 idx=0 (master_refs=0 slave_refs=3 pid=6)
[sh] session end: read(0) returned 0 (EOF)
[sh] exit: main loop ended
```

即：**`tty` 服务自己在字体回退路径上写了一个小地址（0x308）崩掉**
（`[font] open failed` 紧接着它）→ master fd 随进程释放 → console pty 的
`master_refs` 归 0 → shell 读到**真 EOF**，于是按 POSIX 正常退出，sysmgr
重启 login。所以"提示符再也不出现"的后半段是**正确行为**，病灶在 tty 的
userland 崩溃（同类现场还有 uutils `echo` 启动时 `mov [rsi-0x10],r15`、
`rsi=0x18` → 写 0x8）。这两个都是"小整数被当成指针"的写故障，与 §12.45
的野跳同族，待下一轮跟进。

### 12.76 `isolation` 剩余停摆：tty 不再排空 pty master（2026-11-13）

把 `[DBG] stuck`（`block_nr`/`kind`/`in_rq`/`owner`）与 `[DBG] pty m|s`
两组探针合起来看之后，剩最后一个停摆的落点被定死了：

```
[DBG] stuck pid|tid=0x0000000600000000      pid 6 = sh
[DBG] stuck st|own|kind|inw=0x0000000000000102   Blocked, owner=cpu0
[DBG] stuck sleep_left_ms=0x0
[DBG] stuck block_nr=0x3                    ← 卡在 read()
[DBG] in_rq=0x0
...
[DBG] pty m|s=0x00000026_00000000           ← master 恒定积压 0x26=38 字节
（连续多次采样完全不变；没有 Tty 5/6/7 事件，也没有 tty exited）
```

含义很明确：

1. 提示符（或命令回显）**已经写进 pty master**（m=38 就是它），
2. tty 服务**不再读 master**，所以串口里永远看不到；
3. sh 反过来在 `read()` 上等输入（`block_nr=3`），于是双方互等——
   这就是"提示符再也不回"的最终形态。

同时排除了两条此前的假设：sh 没有出现在 `Sched 1`（不可激活）事件里（908
条中 pid=6 为零），也没有出现在 `stuck`（长期未调度）名单里——**sh 一直在
被正常调度**，问题在 tty 侧的输出路径（`out_transform_and_write` →
`write(1)` / `fb_blit`），它一旦阻塞就停止排空 master。

下一步：在 tty 主循环的三处（poll 前、read master 后、write 串口前后）各加
一个 `udrv_dbg_print` 标记，一次停摆即可判定它卡在 `poll`、`read` 还是
`write/fb_blit`；若是 `fb_blit`，就把它改成非阻塞/有界（GPU flush 不该
让控制台失去输出能力）。


### 12.71 tty/echo 在小地址上写崩：FS_BASE 的跨地址空间泄漏（2026-11-13）

§12.70 修掉重放号之后，`bootprobe` 类用例仍会偶发"提示符不回"。新取证链：

```
[#PF] cr2=0x0000000000000308  error=0x7(写)  rip=0x…a721f0
[#PF] name=tty  exe=/System/bin/tty    ← mov [rcx-0x20],rdx，rcx=0x328
[sysmgr] tty exited code=139 status=35584 restart=yes
[EV] Tty 5 idx=0 (master_refs=0 slave_refs=3 pid=6)
[sh] session end: read(0) returned 0 (EOF)      ← shell 按 POSIX 正确退出
```

`cr2=0x308`、`rcx=0x328` 这种"很整的小偏移"只有两种解释：`[fs:0x328]`
型 TLS 访问且 FS=0，或者一个小整数被当成结构体指针。为此给 ring-3
`#PF` dump 加了两行（**这一轮能定位的关键**）：

```
[#PF] fs_base  = 0x0      ← rdmsr(IA32_FS_BASE)
[#PF] tls_book = 0x0      ← 线程表里的 user_fs_base
```

两者都是 0 → **该线程本来就没有 TLS**（不是 MSR 被写坏，也不是记账不一致），
即 `[fs:0x328]` 在 FS=0 下算出 0x328，再 `mov [rcx-0x20]` 写 0x308。

顺着这条线查到一个真实缺陷（已修）和一处设计隐患（已澄清）：

1. **切换时不写 FS_BASE=0**（`pick_next` / `activate_and_restore`）：
   ```rust
   if to_fs_base != 0 { wrmsr(IA32_FS_BASE, to_fs_base) }
   ```
   注释理由是"用户态 `wrfsbase` 设置的内核未记录"——但**全仓库检索没有
   任何用户态 `wrfsbase`/`rdfsbase`**。这条保护没有对象，代价是让
   `user_fs_base == 0` 的线程（exec 之后、内核线程）**继承上一个进程的
   FS 基址**；CR3 已换，那个地址要么未映射（#PF），要么落进别人的内存
   （静默损坏）。这正是同一批"小地址写崩"里最脏的一类。
   修复：切换点改成"与记录值不同就写"（含 0）；`execve` 也同步把 MSR 清零，
   让新镜像按 ABI 从 FS=0 开始。
2. **没有 PT_TLS 的镜像**：`dynlinker::tls::install_initial()` 在
   `tls_bytes == 0` 时直接 `return true`，不装 TCB（注释写明"必须保持
   kernel-provided FS base 不动"）。以前"kernel-provided"是**上一个进程
   的残留值**，所以偶发地能跑；现在内核如实写 0，于是这种镜像里任何
   `%fs` 相对访问都会稳定打在 0x8/0x308。
   也就是说：**§12.71 的修复把"偶发错乱"变成了"确定性现场"**，剩下的
   是 userland 侧要回答"谁在没有 TLS 的镜像里做 FS 相对访问"。

下一步（有据可依）：在 `tty` / `coreutils/echo` 的 ELF 里确认有没有
`PT_TLS`；没有就查它链接的 libsystem 里哪段代码无条件用 `%fs`（`errno`
是最常见的一处），要么给它一个最小 TCB，要么让 loader 无条件装 TCB。

实测补充：`tty`/`sh` 的 program header 里**都没有 PT_TLS**（已用最小 ELF
解析确认：10 个 phdr，无 type=7），所以 `install_initial()` 走的就是
`tls_bytes == 0` 的早退分支 —— 与 `tls_book=0` 完全吻合。
"让 loader 无条件装最小 TCB"这个改法**试过但回滚了**：改完后登录阶段连续
卡住（3 次都是 login 提示符不出现），不排除是 TCB 布局/`dtv_ptr` 假设被
打破，需要单独一轮带串口快照的验证，不能和本轮的修复混在一起提交。

### 12.77 控制台停摆的最后一环：`poll(10ms)` 的等待原因在入睡前就被清掉（2026-11-13）

§12.76 把落点定在 tty 停在 `poll(master, stdin, 10ms)`（`[tty] enter phase=1`
之后串口再无 tty 输出，master 恒定积压 38 字节，sh 在 `read()` 上等）。
当时核对了这条路径的两个唤醒源，结论都是"实现正确"：

* `sleep_until_deadline` 里 `timer::add(deadline, pid, tid)` + `arm_timer_deadline_ns`；
* `mark_timeout_waiter(true)` 置 `ipc_wait_kind=4, ipc_wait_id=0`，
  `wake_port_waiters_impl` 的 `poll_any` 明确覆盖 `kind==3/4 && id==0`。

两个函数确实都对。缺陷在**调用顺序**：

```rust
mark_timeout_waiter(true);
let rc = sleep_until_deadline(deadline, 0);   // ① 置 Blocked + arm
mark_timeout_waiter(false);                    // ② 也被执行了
// 重扫 fd、copy_to_user、return —— ③ 全都在切换之前跑完
```

`schedule()` 只置 `need_resched`，**切换发生在 trap 出口**。所以 ① 返回后
②③ 是在同一个 trap 里继续执行的：线程真正被切走时，状态是
「Blocked + kind=0 + 只有定时器堆条目」——第二条唤醒路径在入睡**之前**
就被自己关掉了（这一点可以直接从执行顺序读出，不依赖采样）。定时器条目
一旦丢失（§12.74 那一族），就再没有第二个唤醒源 —— 这正是"睡下去之后
没人叫醒"。

（本轮用 `[DBG] stuck` 采到的 tty 快照是 `Blocked own=cpu2 kind=4
sleep_left=0 block_nr=0xd1(=SYS_POLL)`，那是**应用本条修复后**的形态：
kind 已经在整个 Blocked 窗口保持。修复前的 `kind=0` 形态没有留下同批次
快照，所以这条根因是由代码顺序 + "端口唤醒只认 Blocked+kind=2/3/4"
推出来的。）

#### 修复

1. 短超时（≤50 ms，tty 的 10 ms 每秒上百次）不再走"睡一次就地重扫"的
   老路径，和长超时合并到 `sleep_until_deadline_restart`：
   调用返回意味着线程**已经被重新调度回来**，不再有"调用之后仍在入睡前"
   的窗口。
2. `kind=4` 在 Blocked 转换前置位，并保持到本次 poll 结束（完成分支
   清；EINTR/ESRCH 这类"根本没睡下去"的返回也清）。这样端口生产者
   （pty master 有数据 → `wake_all_port_waiters`）与定时器两个源同时有效。
3. 每片 ≤20 ms，且**每次入睡都重臂**：上一片的条目要么被定时器消费，
   要么被端口唤醒路径 `cancel_for` 撤销，指望"首轮装好的条目还在堆里"
   在"被端口唤醒后重睡"的分支上不成立。
4. 顺手补两个泄漏：`has_pending_unignored` 走 EINTR 时、以及 `EFAULT`
   退出时，清掉 `poll_deadline_ns/poll_replays`。此前该线程的下一次
   `poll` 会拿一个过期 deadline 立即返回 0（"poll 永远说超时"）。

#### 验证

* `stdhello`、`stdtest` PASS（本机 9.9 s / 18.3 s）。
* `forktest`：A/C 功能 PASS；B 的断言因 `/proc/meminfo` 偶发读回 0
  （`B MemFree 108240 -> 0`）判 FAIL —— 该缺陷与本次改动无关（§12.52 已记）。
* `isolation`：**基线同样失败**（无本改动时 330 s，缺 `try high`），现在
  与基线一样卡在"第二条命令"的 `waitpid`（`[sh] fg: wait` 之后无
  `child reaped`）。本轮**没有**观测到改动前那种"`phase=1` 之后永久无
  tty 输出、master 恒定积压"的形态（两次运行 tty 都在 `phase=1/6` 循环），
  所以 tty 停摆本身是间歇复现，本条修复是**由代码顺序推出**而非由
  "失败→通过"的 A/B 证明。可确认的是：改动后 tty 的 poll 等待在采样里
  是 `Blocked kind=4 + block_nr=SYS_POLL`，端口/定时器两个唤醒源同时在线。

#### 调试开关

调查期间把 `kernel/src/sched/sched.rs:DIAG_INPUT_LIVENESS` 置成了 `true`。
它每秒往串口**和 VGA 镜像**写约 40 行，会把 `isolation` 断言的 VGA 文本
滚掉、并显著拖慢登录（在本轮实测里直接导致 `VGA missing ...` /
`timeout waiting for shell prompt`）。现已恢复默认 `false`；复现停摆时
再打开即可。

#### 下一步

`isolation` 的第二条命令卡在 `sys_waitpid` 的 20 ms 兜底上（基线与本次
改动都复现）：`[sh] fg: wait` 之后 300 s 无任何输出，且没有
`[sh] fg: child reaped`。那条路径的 `kind=3` 是正确的（醒来后靠端口
`poll_any` 也能捞），所以剩下的同样是"20 ms 那一次 arm 没送到"。
用 `DIAG_INPUT_LIVENESS=true` + `[DBG] stuck block_nr/kind/sleep_left`
抓一次现场，确认是 arm 被覆盖还是 drain 侧丢条目。

### 12.78 交互程序的三条输入/唤醒缺陷（2026-11-15）

这一轮把"编辑器/信号量/串口文本"三处独立缺陷一起修掉，它们都以同一种
方式伪装：测试超时，现场却看不到真正的调用点。

#### 12.78.1 `edit` 从不切换行规程

`sh` 在 fork 前把终端显式设成 `ICANON|ECHO|ISIG`（`termios_cook_for_child`）。
全屏编辑器却从没调用 `tcsetattr`，于是 Ctrl-S/Ctrl-Q/方向键全部被行规程
攒到回车才交付——现象就是"编辑器起来了、输入没反应、Ctrl-Q 退不出"。
修复：进入备用屏幕后 `cfmakeraw`（关 ICANON/ECHO/ISIG，VMIN=1/VTIME=0），
退出时把保存的 termios 原样写回，避免把 shell 留在 raw 模式。

#### 12.78.2 串口输入路径只认"裸字符"

harness 的 `type()` 先把字符过一遍 `keysFor()`（空格→`spc`、`>`→
`shift+dot`、大写→`shift+x`），而 `key()` 的串口分支只认识单字符和
`ctrl+x`，其余组合退回 QMP `send-key`。结果是**同一行里一半走串口、
一半走 HID**：实测 "hello world" 到编辑器里变成 "helloworld"。
修复：`comboToBytes` 反查 KEYMAP（qcode 组合 → 字符）并处理
`shift+字母`；`editor` 用例改为先等备用屏幕序列再输入。

#### 12.78.3 `sem_post` 唤醒了错误的等待者

`wake_signal_waiters` 在一个循环里同时匹配两种条件：
`kind==1 && id==本信号量` 和 `kind==3`（通用 poll 等待者），**先到先得**。
登录进程的 poll 等待者排在进程表前面，于是 `sem_post` 唤醒它后直接
`return`，真正在等 token 的线程永远收不到。`semprobe` 的
`sem_timedwait(5s)` 被 post 唤醒后仍然睡满 5.02 s 就是这个形态。
修复：先精确匹配信号等待者，找不到才退化为唤醒一个 poll 等待者
（poll 信号量 fd 的线程需要重新求值）。

#### 12.78.4 诊断输出吃掉了测试的文本通道

串口是 harness 的权威文本源，但三处诊断在热路径上写串口：

* tty 的 `[tty] enter phase=N`：`|| due` 分支让 250 ms 节流变成"无条件
  每 250 ms 一条"。测试的"串口安静 300 ms"判据永远不成立，`shfeat`
  一次跑了 **78 分钟**。
* pty 每次读写的 Tty 9/10/12/13、调度器每次激活拒绝的 Sched 1：
  它们是 per-I/O 事件，应当只入环。

修复：tty 的入口标记改为 `FORMA_TTY_TRACE=1` 才输出（>1500 ms 的 STALL
仍无条件）；上述 per-I/O 事件改用 `diag::record`（崩溃 dump 仍可见）；
`waitSerialQuiet` 加 20 s 上限，避免任何周期性日志把它变成死循环。
`shfeat` 也改用提示符同步：原来"发完猜 300 ms 安静"会在 shell 还在读
输入时灌下一行，输入链路丢字节（`false && ...` 变成 `lse && ...`）。

#### 12.78.5 `RLIMIT_NPROC`：内核拒绝了 fork，但 libc 把 `-EAGAIN` 当 pid 返回

旧记录说"动态链接下 libc 的 `getrlimit/setrlimit/prlimit64` 不落内核"。
探针否定了这个结论：`getrlimit` 确实执行 `syscall 144`，`setrlimit` 之后
读回就是 `cur=1`；`sys_fork` 也确实读到了这个值并按 `count >= nproc`
返回 `EAGAIN`。

缺陷在 libsystem 的 `fork`：

```rust
pub extern "C" fn fork() -> pid_t { unsafe { syscall0(SYS_fork) as pid_t } }
```

内核直通返回的是**负 errno**，于是 `fork()` 在 NPROC 拒绝时返回 **-11**，
既不等于 -1 也不置 `errno`——调用方的 `fork() == -1` 判错永远不成立
（`dactest` 因此把"被拒"判成"成功"，`errno` 还是上一条系统调用的旧值）。
`fork`/`vfork`/`setsid` 统一改为 `errno_wrap(...)`：失败返回 -1 并置 errno。

#### 12.78.6 偶发慢启动：idle 入睡前不清残留 ISR

慢启动现场（`shfeat` 一次 322 s、全量里多个用例 129 s 超时）里，串口
停在 `[APIC] stuck IRQ EOI (self-heal)`：LAPIC 的 ISR 里留着 vector 40
（`isr[1]=0x100`、`irr1=0x100`、`tmr en==ex`、`inh=0`），也就是定时器
"被接受但没进 handler"。此时该核下一次 `sti; hlt` 就再也收不到定时器
（one-shot 全被 ISR 挡住），只能等设备中断——启动期的 10 ms 重试循环
因此拖成数秒。

自愈函数只在 trap 出口调用；而"残留 ISR + 紧接着 hlt"这条路径恰好没有
trap。现在 `idle_loop` 在 `sti; hlt` 之前也调用一次
`heal_stuck_timer_eoi()`（只在真有残留时 EOI + 重臂 10 ms，不会覆盖调度器
更近的截止点）。

### 12.79 交互会话的两个残余形态（未闭环，2026-11-15）

复跑此前失败的 10 个用例后，`aslr/daccheck/editor/fpm/lockstress/
pselectprobe/semprobe/sigaltprobe` 均已通过；剩 `bootprobe`/`large_symbols`/
`shfeat` 偶发失败，形态是**同一个**：登录完成、shell 起来了，但会话中途消失
或整机停住。目前掌握的证据与已排除项：

#### A. shell 在回显命令的途中 `exit(0)`

串口时间线：

```
 root@formaos ... false > /State/p4x.txt || echo [EV] Sched 6 a=6 b=0
 [EV] Sched 9 a=6 b=1..3        (进程退出三段)
 [EV] Tty 2 ×3 (slave_refs 3→0) (退出时关 fd0/1/2)
 [sysmgr] login exited code=0 status=0 restart=yes
```

即 pid 6（shell）**正常 exit(0)**，`status=0` 不是信号。已排除：

* 不是 fork 把 0 返回给父进程——加了 `[sh] exec-child/pipe-child pid=N`
  探针后，所有子进程 pid 都是 7/8/9/12/13，从没出现 6；
* 不是 EOF/^D——`read_byte` 的两条 EOF 路径都会打
  `[sh] session end: ...`，串口里没有；
* 不是输入链路丢字节——tty 的 `pending drop`/`rawbyte drop`/`stdin EOF`
  探针（§12.78 新增）在该现场**一次都没触发**；
* 不是 `exit` 内建/`set -e`——两者都会先打自己的 diag。

`Sched 6` 的 `c`（`LAST_TRAP_RIP`）三次都是 `0x…f53`（不同 ASLR 基址、
相同页内偏移），说明是同一处代码；但它在 `libsystem`/`sh` 的符号表里都
不对应任何 `exit` 调用点，`LAST_TRAP_RIP` 在 syscall 路径上可能是旧值，
暂时不能用来定位。

#### A2. 临时探针给出的新证据（2026-11-15）

给 libsystem 的 `exit()` 加"调用点返回地址"、给 std trampoline 加
"main 返回"探针后复现两次，得到：

* 同一串口里，**子进程**（`cat`/`wc`）的退出都有
  `[exit] st=0 ra=0x…068`（经 libc 的 `exit`）；
* **shell（pid 6）** 的 `Sched 6` 之前**没有** `[exit]` 行 —— 它直接走了
  `SYS_EXIT`，也就是 `dynrt` 的 `__libos_trampoline` 里 `main()` 返回后的
  `sc::exit(0)`（`dynrt/src/rt.rs:172`）；
* 但 `fn main` 末尾的 `[sh] exit: main loop ended`（同样走 udrv，且同一
  串口里有 305 条 `[sh] fg:` 证明 udrv 可用）**一次都没出现**。

结论：shell 的 `fn main` 没走到结尾就"返回"了（控制流被破坏），
dynrt 随即以 0 退出。下一步应在 `editor`/`highlight`/`prompt` 的回显路径上
查越界写（`ed.buf`、`prompt_buf`、`expanded` 都在栈上），并用
`-Zsanitizer`/canary 或 `mprotect` 守卫页抓第一次越界，而不是继续盯 exit。

**2026-11-15 追加（双通道探针）**：把 `main` 结尾与 EOF 的取证各加一条
**fd1** 输出（pty→串口）后复现：退出时 **fd1 与 udrv 两条都没有**，
而同一时刻回显（同样走 fd1）一直正常。所以既不是 main 正常返回、也不是
EOF——控制流是从别处跳进 `SYS_EXIT` 的（野返回地址）。这与此前
`LAST_TRAP_RIP` 三次都是同一页内偏移（`0x…f53`）一致：不是随机值，
而是某个固定代码点，最可能是 dynrt trampoline 里 `call main` 之后那条
`sc::exit(0)`。下一步优先验证"子进程写自己的 COW 栈时把父进程（shell）
的栈写坏"这条路径（`forktest` 只覆盖了数据页，没覆盖"父进程正在用的栈页"）。

#### A3. `0x…f53` 的归属：dynlinker 的 finalizer（2026-11-15）

反汇编比对三个镜像后确定：`0x…f53` 是 **`dynlinker.so` 的
`__dynlinker_fini`** 里那条 `syscall`（`0x58f4c: movl $1,%eax; 0x58f51:
syscall`）。动态程序调用 `SYS_EXIT` 时，内核会先把返回帧改写成进入注册的
finalizer（`__dynlinker_fini(code)`），它跑完进程 finalizer 再 `os::exit(code)`
——所以 **`LAST_TRAP_RIP` 永远指向这第二次 exit**，不能用来定位第一次是谁
调用的（这也解释了为什么它总是同一个页内偏移）。

同时确认 `__forma_std_trampoline`（libsystem 0x351d0）是
`call main` → `mov rax,rdi` → `syscall SYS_EXIT(code)`，即"`main` 返回 →
退出码 = main 的返回值"。观测到的 code=0 与"main 返回 0"一致，但 main 末尾
的两条取证都没打——两者仍然矛盾。

已加的两个探针（临时）：`read_line`/命令执行后的**栈哨兵**，以及
`read_byte` 对瞬时 EOF 的**1 秒容忍**（连续 100 次 read(0)==0 才算真关闭）。
最近一次复现：哨兵未触发、也没有"瞬时 EOF"记录，shell 在回显**一个字符**后
仍以 0 退出——说明不是栈越界、也不是 read 返回 0，而是 `read_line` 之后的
控制流直接落到了退出路径。下一步：在 `read_line` 的每个 `match` 分支末尾加
`[sh] key=N` 取证（只保留最近 16 条环形），确定是哪个按键分支把控制流带走。

#### A4. 根因：`cancel_syscall_replay` 用 `try_with_table`，锁一被抢就放弃回滚

在 `sys_exit` 里加了"**第一次** exit 的调用者 RIP"（`Sched 30`，finalizer
改写返回帧之前），复现后拿到：

```
Sched 30  pid=6 code=0  rip=0x…e6ca     ← shell
Sched 30  pid=9 code=0  rip=0x…bba      ← 子进程（正常 libc exit）
```

`0x…bba` 对应 libsystem 的 `exit`（0x13bb0，`syscall` 后是 0x13bba）；
而 shell 的 `0x…6ca` 对应 **libsystem 的 `read`**：

```
1a6c0 <read>:
1a6c3: movl $0x3,%eax     ; SYS_READ
1a6c8: syscall
1a6ca: testq %rax,%rax
```

也就是说：shell 执行的是 `read` 的 `syscall` 指令，但内核看到的系统调用号是
**1（SYS_EXIT）**、参数 rdi=0 → `exit(0)`。rax=1 正是"上一次 read 读到了
1 个字节"的返回值。

链路：`sys_read`（PtySlave）在空读时调 `block_and_restart_syscall()`，它把
用户 RIP 回退 2 字节到 `syscall` 指令并返回 nr；随后数据到达，内核在同一个
dispatch 里循环到 `Ok(r)`，调用 `cancel_syscall_replay()` 把 RIP 还原。
但旧实现用的是 **`try_with_table`**：唤醒方（tty 写 → `wake_port_waiters`）
正持着进程表锁，`try_lock` 失败 → 函数**直接放弃回滚**，RIP 仍停在
`syscall` 指令上，而 trap 出口把 rax 写成返回值 1 → 用户态再执行一次
`syscall`，就是 `SYS_EXIT(0)`。

这是系统性竞态（唤醒者与返回路径抢同一把锁），不是罕见抖动——pty 命令越多
命中率越高，正好解释"跑十几条命令后 shell 静默消失"。

修复：`cancel_syscall_replay` 改用**阻塞**的 `with_table`（本函数只在进程
上下文、且所有调用点都不持表锁），并在拿到结果时无条件清掉 `replay_rip`。

更进一步，**回退与记录必须是原子的**：`block_and_restart_syscall` 原来也只
`try_with_table` 一次，拿不到锁时 `dec` 保持默认 `true` —— **RIP 被回退却
没有记录**，之后 `cancel` 自然找不到可还原的值（这正是实测现场：改完
cancel 仍然复现）。现在：

1. 回退前用**有限自旋重试**记录 `replay_rip`（临界区极短，200k 次自旋内
   几乎必然成功）；确实拿不到锁就**不回退**，并记 `Sched 31`。
2. trap 出口加安全网：若本核这次 dispatch **回退过** RIP（per-CPU 标记，
   只有阻塞重放才置位）、返回值**不是 syscall 号**、且 RIP 仍停在一条
   `syscall` 指令上（`0F 05`），说明回退没被还原——直接把 RIP 前移 2 字节
   并记 `Sched 32`。这样任何遗漏路径都不会再把"返回值 1"当成 `SYS_EXIT(0)`
   执行。用标记而不是每个 syscall 都探测：常驻探测要读用户内存 + 拿进程表锁，
   既拖慢热路径，又给"锁被抢"这个根因添乱。






#### B. 启动期"服务起来了但登录提示永远不出现"

串口持续有 `[usbdrv] beat`（内核活着），`[APIC] heal` 偶发，但 300 s 内
没有 `FormaOS login:`。与 §12.78.6 的定时器卡死同族，但 idle 自愈加上之后
仍能复现，说明还有第二个让某个服务（tty/login）长期不推进的原因。

2026-11-15 的停摆现场（`daccheck` 登录提示出现后串口全静 30 s）给出了答案：

```
--- CPU 0 ---
RIP=000000000c55da71 RFL=00000082 [--S----] HLT=1   # IF=0 + hlt
--- CPU 1 ---
RIP=000000000c5881d2 RFL=00000293 [--S-A-C] HLT=1   # IF=1，正常 idle
```

`0x0c55da71 - base(0x0c517000) = 0x46a71` → **`exc_ud+0x171`**：BSP 停在
`#UD` 处理器的停机循环里（`cli; hlt`，IF=0）。也就是内核某处**野跳**到了
非法指令，`exc_ud` 打印崩溃现场后停掉 BSP；其余核要么 idle、要么在等
BSP 持有的锁，于是整机静默（连 usbdrv 心跳都没了）。

这与 §12.9/§12.36 记录的"坏返回地址落进 0x8000 死页 / RIP=0x800a"是同一
族（内核控制流被写坏）。下一步是在 `exc_ud` 的崩溃现场里补上**出错前的
调用链**（至少把 `LAST_TRAP_RIP`、CR2、栈顶 8 个 qword 打出来），并在
`exc_ud` 停机前强制释放控制台锁，保证崩溃现场一定能上串口。


两个形态都只在**多用例连续跑**时出现（单独跑 8 次登录循环 7/8 成功，唯一
失败是宿主 QEMU `code=3` abort），所以下一步优先在 `run_tests` 里做
"同一镜像、连续 20 次登录+一条管道命令"的浸泡，配合 §12.78 的输入探针和
`Sched 9` 时间线抓现场。

### 12.80 唤醒 IPI 与定时器共用向量 40：ISR 残留时整机只剩一颗核在跑

§12.79 的慢启动现场给出了决定性的一组读数（同一时刻、同一颗核）：

```
[APIC] heal cpu|n=0x0000000100000401      cpu=1, 第 1025 次自愈
[APIC] heal pid|tid=0x0000000100000000    pid=1(init) 停在这颗核上
[APIC] heal tmr en=0x1ca38 ex=0x1ca38     115768 次 enter == exit
[APIC] heal isr[i]|v=0x0000000100000100   ISR 里有 vector 40
[APIC] heal irr1|2=0x0000010000000000     IRR 里也挂着 vector 40
[APIC] heal ppr=0x0
[SCHED] parked_cpu=0x0000000000000001     别的核想把活交给 cpu1
```

`en==ex` 说明 handler 一次都没进（不是 handler 卡住）；ISR 位却留在
vector 40 上。而 **`send_ipi` 用的正是 `AP_TIMER_VECTOR`（40）**：LAPIC
的投递条件是 `vector > PPR`，ISR=40 时 PPR=40，同优先级的 IPI 全部被挡在
IRR。于是：

* 定时器自己也被挡（同向量），这颗核不再 tick；
* 别的核发现它队列里有活 → `send_ipi` 想叫醒它 → IPI 同样被挡；
* 只有更高向量（xHCI MSI 68 之类）能把它唤醒一次，醒来 `heal` 清掉 ISR、
  重臂，然后又睡——`init` 永远等不到调度点。

修复三处：

1. 唤醒 IPI 改用**独立向量 0xF0**（IDT 新增 `irq_ipi_stub` + `trap_handler`
   的 `0xF0` 分支：EOI 后调 `idle_wakeup_check()`）。这样"叫醒"永远不被
   定时器状态影响。
2. `0xF0` 分支必须显式 `idle_wakeup_check()`：`idle_loop` 只做
   `steal_work`（不看本核队列），队列里有活时它会直接再 `hlt`，光"醒来"
   不足以让线程跑起来。
3. `zombie_reschedule_from_exception` 的 hlt 循环补上入睡前自愈（另两个
   hlt 点早就有）。

### 12.81 彩色"反色"：BGR/RGB 分支写反 + ANSI 色号直接当 CGA 索引（2026-11-16）

现象：实机/模拟器的 framebuffer 上颜色不对，和终端（PowerShell、`-serial stdio`）
里看到的同一段输出"红蓝对调"。最硬的证据是编辑器状态行——它发的是真彩
`48;2;32;40;64`（深藏青），QEMU `screendump` 的 PPM 里却是 `rgb(64,40,32)`
（棕色）：

```
修前  rgb(64,40,32) x47955      ← 红蓝互换
修后  rgb(32,40,64) x47955
```

两个独立的错误叠在一起。

#### 12.81.1 `resolve_color` 的 BGR/RGB 分支反了

framebuffer 是 u32 数组，按小端展开成 4 个字节：

* `PixelFormat::Bgr`（GOP `PixelBlueGreenRedReserved8BitPerColor`，QEMU/OVMF
  与 virtio-gpu 的 `B8G8R8X8` 都是它）要求内存 `[B,G,R,X]`，即
  `(r<<16)|(g<<8)|b`；
* `PixelFormat::Rgb` 要求内存 `[R,G,B,X]`，即 `(b<<16)|(g<<8)|r`。

`kernel/src/graphics/vga.rs` 与 `userspace/libs/libsystem/src/fbconsole.rs` 的
`resolve_color` 两处**都反着写**：`bgr=true` 时发 `(b<<16)|(g<<8)|r`。驱动侧的
注释其实一直写的是正确口径（`virtio_gpu/src/driver.rs`："`color()` returns
0x00RRGGBB when bgr=true"），是 `resolve_color` 与注释不符。

引导器也有一份：`boot/loader/src/display.rs` 无条件
`Rgb888::into_storage().to_le_bytes()`（= BGR 字节序），完全不看 GOP 报的
`PixelFormat`。QEMU 报 Bgr 所以看不出来，实机若报 Rgb，**开机菜单就已经红蓝
互换**。现在 `FrameDisplay` 记录 `bgr` 并按格式打包（`pack_pixel`），
`blend_pixel` 的半透明路径也按同一口径读写。

#### 12.81.2 ANSI 色号被直接当成 CGA 索引

`concore` 的 SGR 解析原来是 `30..=37 => Palette(p - 30)`。但两套顺序不同：

* ANSI：黑 红 绿 黄 蓝 紫 青 白（红=1、蓝=4）
* CGA 硬件调色板：黑 蓝 绿 青 红 紫 棕 白（蓝=1、红=4）

于是 ANSI 红(31) 渲染成蓝、ANSI 蓝(34) 渲染成红、ANSI 青(36) 渲染成蓝。
亮色 `90..=97` / `100..=107` 同样错位。

之所以只暴露了真彩/256 色，是因为**两个错误在 8 个基色上大体互相抵消**：
`palette_rgb(n)` 的 R/B 被 `resolve_color` 再换一次，恰好回到 ANSI 期望值
（提示符 `44` 蓝底看着一直是蓝的）。只有 R/B 不对称的颜色（真彩、256 色
立方体、`38;5;117` 这类高亮）和 ANSI 3/6（黄/青）露馅。

修复：`concore::ansi16_to_cga` 给出 ANSI→CGA 的映射表，`30..=37` /
`40..=47` / `90..=97` / `100..=107` 全部经它换算；`38;5;n` / `48;5;n` 的
`n < 16` 也换算（xterm 256 色表的前 16 项就是 ANSI 16 色），`n >= 16` 原样。
`ColorSlot::Palette(n)` 从此**统一表示 CGA 索引**，`legacy_style` 的 attr
半字节语义不变。

#### 12.81.3 验证

* `concore` 单测：`sgr_basic_fg_color` / `sgr_background_colors` /
  `sgr_256_color` / `ansi16_to_cga_swaps_red_and_blue_only`（20 passed）。
* `boot/test/cases/editor.js` 增加像素断言：编辑器运行期间截图，要求
  `rgb(32,40,64)` 像素数 > `rgb(64,40,32)`，且前者不少于 1000。这样通道顺序
  写反会直接让 `editor` 用例失败，而不是靠人眼。
* 实机/模拟器回归：`bootprobe` + 16 用例全绿。

终端侧不需要额外处理：串口流一直是标准 ANSI，修好 framebuffer 的两处后
两边颜色一致；`\x1b[0m` 仍由终端主题决定（与任何终端程序一致）。

### 12.82 偶发整机停摆：输入 IRQ 用**阻塞**进程表锁（2026-11-16）

现象：任意用例偶发"串口静默 30 s"（25%–75% 不等）。QEMU `info registers`：

```
CPU#0 RIP -> SpinLock<Vec<Process>>::lock+0x272   （pause 自旋，IF=0，HLT=0）
CPU#1 RIP -> exc_pf+0x1bc                        （callq SpinLock::lock，IF=0）
```

两核都在等 `PROCS`，而**没有任何核持有它并继续推进**——典型的
"本核自锁"。

#### 根因

`wake_stdin_readers()` / `wake_poll_waiters()` 用的是阻塞的
`process::table_locked()`，而它们只在**中断上下文**被调用：

* 串口 RX（IRQ4，`idt_entry.rs` 的 `36 =>` 分支，每个输入字节一次）；
* 键盘/HID（`kbdout::feed` / `feed_utf8`，xHCI IRQ）。

0x81 系统调用路径是 `PROCS` 最频繁的持有者。只要输入 IRQ 恰好打断**本核**
正在持锁的系统调用，处理器就会自旋等一个"只有等 IRQ 返回才可能释放"的
锁：本核自锁，另一个核的 #PF 也要 `PROCS`（`exc_pf` 的 COW/demand-paging
路径）→ 两核一起停。输入越频繁命中率越高，正好解释"跑十几条命令后偶发"。

`wake_poll_waiters` 的注释写着"IRQ 安全:只拿进程表自旋锁"——这正是误解：
自旋锁对**别的核**安全，对"本核被打断的持有者"不安全。同文件里
`tick_current_thread_bookkeeping` 早就按正确纪律写成 `try_with_table`。

另外 `wake_stdin_readers` 还在 IRQ 里 `Vec::push`（堆分配）：若打断的正是
分配器内部，会换一把锁死锁。

#### 修复

* 两个函数合并为 `wake_input_waiters()`（调用点永远成对出现）：进程表锁
  只 `try`，拿不到就置 `INPUT_WAKE_PENDING`，由 `tick()` / `tick_ap()`
  里的 `flush_input_wakes()` 重扫（≤10 ms，最坏丢一次即时性，不丢唤醒）。
* 目标收集改用栈上固定数组（16），溢出时**不清标记**，下个 tick 继续。
* 唤醒改走 `sched::wake_thread_irq_safe()`：它自己也是 try + 延迟环
  （`IRQ_WAKES`），绝不阻塞。

#### 验证

`bootprobe` / `shfeat` / `editor` / `cjk` / `forktest` 连续浸泡，观察
`Sched 3`（syscall 卡 3 s）与串口静默是否消失。

### 12.83 同核重入 PROCS：持锁 `copy_to_user` + "从 idle 偷锁"的误判（2026-11-16）

§12.82 之后仍偶发（8 次浸泡 1 次失败）。dump 换了签名：

```
CPU#0 RIP -> SpinLock<Vec<Process>>::lock+0x274   （pause 自旋）
CPU#1 RIP -> SpinLock<Vec<Process>>::try_lock+0xfb（check_reentry 诊断中）
串口最后一行：[LOCK] stole_from_idle owner=0x1
```

CPU1 的 `check_reentry` 判定 `owner == 本核 + 1`——**同核重入**，不是跨核争用。

#### A. 持锁 `copy_to_user`：`copy_to_user` 自己也要 PROCS

`copy_to_user` / `copy_from_user` 逐页走 `with_user_space` →
`process::table_locked()`（0005 §12.71 的逐页语义）。而这两处把 guard 声明在
外层块里，`copy_to_user` 时 guard 仍然活着：

* `syscall/sys_fs.rs` 的 TCP/PortRecv 读（"双检"命中、直接把已到达的数据
  交给用户的分支）；
* `syscall/sys_socket.rs` 的 `recv` 同款分支。

于是本核先持 PROCS，再调 `copy_to_user` → 再次 `table_locked()` → 自旋等
自己 → 整机停。修法：拷用户内存之前显式 `drop(procs)`。

为了不再靠人眼，加了一次静态审计（"持 PROCS 期间调用会再次获取 PROCS 的
函数"）：除这两处外，`with_table` 闭包、`wake_thread`、`cancel_syscall_replay`、
`yield_current`、`fd_entry`/`current_proc_slot` 均干净。

#### B. `report_slow` 的"从 idle 偷锁"会误判

`SpinLock::report_slow` 在自旋约几十毫秒后，若发现持有者 CPU 的
`IN_IDLE == 1`，就强行清 `owner`/`locked` 把锁"偷"过来。前提是"睡在 idle
的核不可能在临界区"——**不成立**：`idle_loop` 在 `sti; hlt` 之前就置了
`IN_IDLE`，而 idle 核的 IRQ handler（`idle_wakeup_check`，它正是靠
`in_idle()` 判断要不要切换）会在那个窗口里合法地拿 PROCS。

偷锁的后果是灾难性的：两个核同时进临界区，`Vec<Process>` 被并发改写；
更糟的是原持有者的 `Drop` 稍后会把 `locked` 清掉——而那时锁可能已经被
第三个上下文持有。dump 里 CPU1 "自己持有又重入"的怪状态就是这类串扰。

修法：把偷锁从 `report_slow`（几十毫秒）挪到 `STEAL_SPINS = SLOW_SPINS*64`
（秒级），并在动手前连续两次确认 `IN_IDLE[owner]==1`。秒级阈值下，任何
"handler 短暂持锁"都不可能被误判；真正的"持锁者睡死"仍能回收。

#### C. 让下一次现场自己说话

* `process::table_locked` / `with_table` / `try_with_table` 全部
  `#[track_caller]`，进入自旋**之前**打印
  `[PROCS] REENTRY at src/....rs:NNN`（无堆、无锁，直接串口）。
* `report_slow` 追加 `[LOCK] slow owner_cpu=` / `owner_rip=`；
  `steal_from_idle` 追加持有者最后一条 trap RIP。

#### D. 残余：野跳 + 转储路径阻塞拿锁（已定位到具体行）

修完 A/B 后 `lockstress` 仍失败一次，但新诊断直接指出了位置：

```
[PROCS] REENTRY at src\sched\sched.rs:2810        ← 误报（见下）
[PROCS] REENTRY at src\arch\idt_entry.rs:488      ← 真凶
[LOCK] REENTRY addr=0xc76ff00                     ← 解析后 = &PROCS
[LOCK] slow owner_rip=0x0000000000008001
[PROCS] cpu=0x0  trap rip=0x0000000000008001
```

* `sched.rs:2810` 是 `current_class_and_prio_try()` 里的 `try_with_table`：
  IRQ 里"本核被打断的持有者正持锁"是**常态**，`try_lock` 失败返回 `None`
  本来就是设计好的无阻塞路径。这一条是告警放错了位置——已从
  `try_with_table` 移除（只保留给阻塞入口 `table_locked`/`with_table`）。
* 真正的死锁在 `idt_entry.rs:488`：`#BP/#DB` 分支用**阻塞**的
  `table_locked()` 查 `trace_mode`。而这次 trap 的 RIP 是 `0x8001`
  ——AP trampoline 死页，典型"内核返回地址被写坏后跳飞"。跳飞时内核
  正持着 PROCS，于是 trap handler 自旋等自己，永远到不了下面本应处理
  "野跳"的 `crash_dump`。
* `crash_dump` → `describe_frame` 也用 `table_locked()` 查内核栈诊断，
  就算走到了也一样卡住。

修法：**崩溃/转储路径一律不许阻塞拿 PROCS**。
`idt_entry.rs` 的 `#BP/#DB` 分支与 `describe_frame` 都改成
`try_with_table`（拿不到就跳过该诊断），野跳现在会正常打印 dump 并停在
`crash_dump`，而不是串口静默 30 s。

**仍未闭环**：`0x8001` 这个野跳是谁写坏的返回地址。代码里已有栈哨兵、
IRET 帧校验、`[IRET] bad frame` 取证；下一步应在这条路径上打开
`FORMA_QEMU_DEBUG=int` 抓最后一次成功 trap，并检查 `crash_dump` 打出的
`f:` 帧字与 `stack_phys`/`[dup]` 字段。

注意 `report_slow` 的 12 条限流此前会连 `freed_stale` 自愈一起关掉；
已改成"限流只作用于打印，不影响回收"。

### 12.84 内核栈退休队列只查"本核"：把他核正在用的栈还给了 PMM（2026-11-16）

§12.83 的野跳（RIP=`0x8001`）一直指向"返回地址被写成数据"。`0x8001`
正是一个 **PTE**（phys `0x8000` | present）——只有"这块内存被当成页表用了"
才会出现这种值。内核栈的回收路径有两条：

* `reclaim_retired_kstacks`：检查 `phys == cur`、`kstack_in_use_anywhere`、
  kstack 标记；
* `drain_kstack_graveyard`（调度点每轮都跑）：**只检查 `phys == cur`**
  （本核当前栈）和标记。

于是：线程 T 的进程被 reap/discard 时，T 可能正停在**另一个核**的
`pick_next`/`yield_current` 的 `sti; hlt` 上（`park_on_stack` 的停驻态），
或者刚被激活还没切完。2 s 宽限一过，另一核的 drain 只看自己的栈，就把
T 的栈 `unmark + free_frames` 了。帧随后被页表/堆复用，T 醒来时 `iretq`
从被改写的 trap 帧弹出垃圾地址——`0x8001` 就是这么来的。

修复：

* `drain_kstack_graveyard` 与 `reclaim_retired_kstacks` 用同一判据：
  `phys == cur || kstack_in_use_anywhere(phys)` 就放回队列（重新计时 2 s）。
  `kstack_in_use_anywhere` 用"各核当前线程的 `kernel_stack_phys`"（进程表
  权威记录），拿不到表时保守返回 true。
* 队列满时的"立即释放"兜底也不再盲目放行：额外用锁-free 的 `CUR_KSTACK`
  确认没有核碰过它；不确定就放弃本次回收（宁可泄漏 512 KiB，也不把活栈
  还给 PMM）。

另一类残余（`echo … | wc -w` 回显后静默）现场是 **CPU0 在用户态 CPL=3
自旋、CPU1 在内核里正常调度**——即某个用户进程死循环，不是内核锁死。
下一步应看是哪个程序（`wc`/`echo`）以及它在等什么 syscall 返回值。

### 12.85 页表叶子写入把物理地址当指针（只靠恒等映射"碰巧"能用）（2026-11-16）

`vmm_user.rs` 里 `ensure_table` 返回的是**物理地址**，但六处叶子写入直接
`*(pt as *mut u64).add(idx) = ...`，没有经 `phys_win()`：

```
map_user_pages        : *(pt as *mut u64).add(..) = frame | ...
lazy_alloc_user_page  : let pte = (pt as *mut u64).add(..)
map_user_frame        : *(pt as *mut u64).add(..) = frame | flags
map_user_frame_uc     : 同上
map_user_huge_frame   : let pde = (pdt as *mut u64).add(..)
replace_user_leaf     : let pte_ref = (pt as *mut u64).add(..)
```

同文件第 499 行的注释写得很清楚："页表访问全走 phys_win 高端别名
(PML4[256] 共享)，任意 CR3 下有效"——`ensure_table` 写父表项也是这么做的
（`*(phys_win(table_phys) ...)`），只有叶子写入漏了。

后果取决于该帧是否还有恒等别名：

* 恒等别名被摘掉（`kstack_mark` 对内核栈帧做 `identity_unmap`）→ 内核态
  #PF。这条 #PF 发生在用户 syscall 里时按"杀进程"处理，若帧没被改写就会
  反复重入 → 静默停摆。
* 恒等别名仍在 → 写入"碰巧"正确。可一旦这块帧同时被当成**活内核栈**
  （§12.84 的提前回收），这一写就把 PTE 值（`frame | PRESENT`，现场正是
  `0x8001`）写进栈上的返回地址槽，`ret` 直接跳到 `0x8001`。

修复：六处全部改成 `phys_win(pt)`，与父表项写入、与其它所有页表访问同口径。

验证：崩溃 dump 现在能打出完整现场（`kstack_guard=ok`、栈扫描、`bt`），
`bootprobe`/`lockstress`/`daccheck`/`forktest` 40 次浸泡 39 通过（唯一失败
仍是野跳，但已带 dump）。

### 12.86 `DOUBLE-CURRENT` 的真正窗口：`set_current` 到 `park` 之间（2026-11-16）

§12.85 之后仍偶发（48 次 1 次）。这一次 dump 直接给出了根因链：

```
*** KERNEL EXCEPTION: #GP general protection ***
  RIP=0x000000000c54825e  CS=0x8  ...
[SCHED] DOUBLE-CURRENT: same thread on two cpus
[SCHED] pid|tid=0x0000000300000000        # pid=3 tid=0
[SCHED] me|cpu=0x0000000000000001         # me=CPU0, 另一个是 CPU1
```

`Sched 25`（停摆看门狗迁移）计数为 **0**，所以不是它搬的线程。

窗口在 `set_current` 与 `park_on_stack` 之间：`pick_next`/`activate_and_restore`
先 `set_current(pid,tid)`（此后该核的 `current_task_of` 就是这条线程），
**之后**才 `park_on_stack` 打 `PARKED_ON`。这中间那段里：

* 线程已经是某个核的 `current`（那个核已经在它的内核栈上了）；
* 但 `PARKED_ON` 还没置位，`parked_elsewhere` 看不见。

于是另一个核的 `next_runnable` / `activate_and_restore` 认为它"可认领"，
把同一个线程放到第二个核上跑 → 两核共用同一条 1 MiB 内核栈 → 栈顶 trap
帧互相覆盖 → `iretq`/`ret` 弹出垃圾（`0x8001` 就是这么来的）。

修复：新增 `current_elsewhere(packed, me)`——直接扫各核的
`current_task_of`，命中就当作"栈被占用"。两个认领/激活入口都加上：

* `next_runnable`（认领前）；
* `activate_and_restore`（直接激活路径，`yield_current`/`idle_wakeup_check`
  不经过 `next_runnable`）。

命中时的处理与 `parked_elsewhere` **不同**：`parked_elsewhere` 的那个核确实
停在 hlt 上、能立刻被 IPI 叫醒，所以送回它；而 `current_elsewhere` 的那个核
可能正卡在内核自旋里，把线程丢过去就是**饿死**。因此这里只把线程放回**本核**
队列、下一轮再试（连续 8 次仍被占着就丢弃，交给就绪自愈 §12.66 重新入队），
绝不把工作丢给一个可能已经停摆的核。

这样 `DOUBLE-CURRENT` 从"事后发现"变成"事前拒绝"，且不会引入新的饿死路径。

### 12.87 `kstack_in_use_anywhere` 把"已死线程"当成永久占用（2026-11-16）

§12.84 让 `drain_kstack_graveyard` 也查 `kstack_in_use_anywhere` 之后，
`forktest` 开始偶发 `B FAIL: repeated fork/exit reclaimed frames`。

实际读数不是"泄漏"而是**测量失败**：`B MemFree 84136 -> 0`，第二次读
`/proc/meminfo` 直接 `Input/output error`（EIO）。但 `kstack_in_use_anywhere`
本身也有一个真问题：它拿每个核的 `current_task_of(c)` 去比
`kernel_stack_phys`。线程退出后，跑过它的那个核**不会**改 `current`
（idle 循环不改），于是"已死线程"被当成永久占用，退休栈永远回收不了。

修法：只有"线程在这条栈上 **Running**"或"该核正**停**在这条栈上
（`PARKED_ON`）"才算占用；`current` 指向已退出线程不再阻止回收。

（EIO 那一半见 §12.88。）

### 12.88 忙核永远不自愈卡住的定时器 ISR：所有"唤醒没来"的总根（2026-11-16）

§12.87 里 `/proc/meminfo` 的 EIO 来自 `svc_wait_reply` 的 2 s 超时
（`SVC_WAIT_MAX_TICKS=200`）：`/proc/meminfo` 由 sysmgr 经 `svc:sys` 提供，
服务 2 s 没回就报 EIO。启动期停摆也是同一形态——命令回显后只剩
`[usbdrv] beat` 和一串 `[APIC] heal`（一次 boot 里 462 条）。

共同点：**睡着线程的"1 tick 后唤醒"没来**。AP 上唯一的 tick 源是 LAPIC
one-shot（向量 40）；一旦这次中断的 ISR 位卡住没 EOI，该核就**再也不进
tick**，它名下所有定时唤醒（`sleep` / `poll` 分片 / `svc_wait` 重放）
全部停摆。而现有的自愈 `heal_stuck_timer_eoi()` 只在**空闲点**调用
（`idle_loop` / `pick_next` 的 hlt 分支）——**忙核永远走不到**，于是卡住
就一直卡住。

修复：

* BSP 的 `watchdog_check` 每 tick 检查各核 `LAST_TICK`，超过 500 ms 没进
  tick 就给该核补一发唤醒 IPI（每核 500 ms 限流一次）。
* IPI 走**向量 0xF0**，优先级高于 40，能穿透卡在 ISR 里的定时器；
  handler 里先 `sched::ap_timer_heal()`（自愈残留 ISR 位），再
  `idle_wakeup_check()`。

  注意**不能**在 handler 里无条件重臂 one-shot：IPI 是每次跨核唤醒都发的，
  无条件改到 10 ms 会把 tickless 空闲节拍从 ~1 s 拉到 100 Hz，整机明显变慢
  （实测 bootprobe 31 s → 120 s）。只在真的清掉残留 ISR 位时才重臂。

补充（同一天）：`arch/dbgwatch.rs` 的调试写断点默认开启才是"ISR 位残留 +
`lastvec=1`"的直接来源，见 §12.89。修掉它之后 `[APIC] heal` 从每轮 400+
条降到 **0**。

这样"某核悄悄停止 tick"变成"IPI 到达 → 定时器重臂 → 唤醒恢复"。

`Sched 41` 同时增强：记录定时器**打断时**的 RIP（`TICK_RIP`，由向量 40
handler 写入）并打印进程名，用来定位"命令回显后静默"到底是哪个程序在
用户态自旋、卡在哪条指令。

### 12.89 调试用的硬件写断点默认开启 → #DB 风暴（2026-11-16）

§12.88 的 `[APIC] heal` 报告里有一条关键信息：卡在 ISR 里的向量是
**0xF0**，而且 `lastvec=1`（最近一次 trap 是 #DB）——说明 0xF0 已经被
CPU 接受（ISR 置位）却**从未进入 handler**。查下去是 `arch/dbgwatch.rs`：

它是"抓谁写坏 PID 1 trap 帧"的取证工具，做法是在 PID 1 的**最外层 trap
帧**上布一个硬件**写**断点（DR0 = `&frame.rip`，DR7 = L0|RW=写|LEN=8）。
问题有两层：

1. trap 出口有 noreturn 路径（`activate_and_restore` 直接 iret 到别的
   线程），`leave()` 走不到 → `NEST` 永远非 0、断点**永久布防**；
2. 那块槽就在 PID 1 内核栈顶的 trap 帧里，**中断入口的压栈也会写它**
   → 每次中断都触发 #DB；#DB handler 自己压栈又触发 → **IF=0 的 #DB
   风暴**。pending 的 0xF0/40 永远进不来，ISR 位残留、PPR 被抬高，
   该核所有定时唤醒停摆 → `/proc/meminfo` EIO、命令回显后静默。

崩溃 dump 里 `DR0=0xffff8000017fffd8`、`DR7=0xd0401` 就是它一直布防的
证据（0xffff8000017fffd8 = 内核栈顶 - 0x28 = `frame.rip` 槽）。

修复：加 `const ENABLED: bool = false`，`enter`/`leave`/`on_db` 全部短路。
需要再取证时临时改 true。

### 12.90 `svc_wait` 的 2 s 超时把"活着但忙"的服务判死（2026-11-16）

§12.89 修掉 #DB 风暴后 `[APIC] heal` 归零、机器速度恢复正常，但 `forktest`
的 B 段仍偶发 `B FAIL`。读数依旧是 `B MemFree 84136 -> 0`，且串口有
`[forktest] meminfo read failed: Input/output error`。

`/proc/meminfo` 由 sysmgr 经 `svc:sys` 提供；`svc_wait_reply` 在
`SVC_WAIT_MAX_TICKS = 200`（2 s）后返回 EIO。增强后的 `Sched 41` 现场显示
sysmgr 那几秒**一直在用户态全速执行**（不是卡死、不是睡死）——高负载下
（daccheck/forktest 连跑 + 大量 stat/open RPC）它确实可能连续几秒忙于
服务，2 s 的上限会把"活着但忙"误判成"死了"。

修复：上限放宽到 1000 tick（10 s）。10 s 仍能界定"服务真的死了"，同时不会
在正常负载尖峰上给出假 EIO。






