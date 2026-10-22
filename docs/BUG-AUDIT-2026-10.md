# FormaOS 全仓 Bug 地毯式审计报告

> 日期：2026-10-22
> 范围：全仓库 Rust 源码（`src/` 494 文件 ~3.7 MB、`abi/`、`kmods/`、`userspace/`、`fpm/`）+
> `build.js` / `boot/` 构建与引导链路。
> 方法：8 路并行深度代码审计 + 人工抽样复核 + 构建验证。
> **本报告只做记录，未修改任何源码。**

---

## 0. 总览

| 严重级别 | 数量 | 说明 |
|---|---:|---|
| CRITICAL | 23 | 可导致内核 panic/abort、内存破坏、越权、磁盘损坏、单机不可恢复 |
| HIGH | 52 | 功能性错误、数据丢失、死锁、ABI 破坏、拒绝服务 |
| MEDIUM | 97 | 语义偏差、资源泄漏、边界错误、健壮性缺陷 |
| LOW | 69 | 硬化项、文档与实现不符、潜在缺陷 |
| **合计** | **241** | 去重后 ~230 条独立问题 |

覆盖子系统：内存管理 / 调度器与进程 / 系统调用 / VFS 与文件系统 / IPC / 架构层（IDT·GDT·trap）/
内核驱动（ahci·nvme·virtio·xhci）/ 用户态运行时（libsystem·libc）/ 动态链接器 /
包管理器 fpm / 引导器与构建系统 / 系统服务进程。

### 最高优先级的 12 条（建议最先修）

| # | 严重度 | 位置 | 一句话 |
|---|---|---|---|
| 1 | CRITICAL | `src/core/memory/vmm_cow.rs:96-104` + `vmm.rs:403-407` | fork 写保护父页后 TLB **从未刷新**，COW 完全失效 → 父子进程互相踩内存 |
| 2 | CRITICAL | `src/core/sync/spinlock.rs:42-45` | `try_lock` 失败路径执行 `sti`（而非恢复原标志）→ 中断处理程序里开了中断 |
| 3 | CRITICAL | `src/core/scheduler/sched.rs:591,1521` | IRQ 上下文里取**阻塞式**进程表锁 → 整机死锁 |
| 4 | CRITICAL | `src/core/blkcache.rs:934,944` | 多块写入时 `e.data[0..buffer.len()]` 越界 panic；同时每次循环都把**整个** buffer 重写到递增 LBA |
| 5 | CRITICAL | `src/modules/graphics/vga.rs:148` | `put_pixel_at` 行偏移漏乘 4 且无边界裁剪 → 双缓冲 OOB 写 |
| 6 | CRITICAL | `src/core/arch/idt_setup.rs:111` | IDT 缺向量 69，virtio-net MSI-X 一收到包即 `#GP` → 内核停机 |
| 7 | CRITICAL | `userspace/libs/libsystem/src/impl_x86_64.rs:2060,2134` | `pthread_join` 释放仍在运行的线程的栈与记录 → use-after-free |
| 8 | CRITICAL | `src/subsystem/syscall/sys_socket.rs:175` | `sendto` 按用户给的 `len` 直接 `vec![0u8; len]` → 单次系统调用打爆内核内存 |
| 9 | CRITICAL | `src/subsystem/syscall/sys_proc.rs:1972` | `rec[60..60+127]` 越界 184 字节数组 → 内核 panic |
| 10 | CRITICAL | `src/modules/filesystem/exfat_fs.rs:851` | exFAT `truncate` 收缩时把 **FAT[0]**（媒体描述符）写成 EOC → 卷头损坏 |
| 11 | CRITICAL | `src/subsystem/process/process_table.rs:222-254` | `reap()` 释放**仍在别的 CPU 上运行**的线程栈与页表 |
| 12 | CRITICAL | `fpm/fpm-core/src/desc.rs:72` | `fpm system upgrade` 从不校验 `.desc` 签名 → 任意 root 代码执行 |

---

## 1. CRITICAL（23 条）

### 1.1 内存管理

**C-01 COW 写保护后从不刷新 TLB，COW 完全失效** — `src/core/memory/vmm_cow.rs:74-77,96-104`，`src/core/memory/vmm.rs:403-407`
> `under_kern_pd` 恢复 CR3 时置 NOFLUSH 位（bit63）；`clone_user_pd` 随后把**读回的** CR3 原样写回 CR3。MOV CR3 带 NOFLUSH=1 **不做任何 TLB 失效**。父进程 PTE 刚被改成只读，TLB 里仍留可写翻译 → 父进程写入直接落到与子进程共享的物理页上。
> **复现**：`fork()` → 父进程写刚被 COW 标记的页 → 无 `#PF` → 父子互相破坏数据。
> **修**：`clone_user_pd` 里写回 CR3 时清掉 bit63，或对每个写保护页做 `invlpg`。

**C-02 2 MiB huge PDE 被切成 512 个用户可写叶子，且 huge 区被当作"空闲"** — `src/core/memory/vmm_user.rs:78-91,605,609`，`src/core/memory/vmm_access.rs:51`
> `is_user_page_mapped` 与 `range_is_free` 都把 huge 叶子当"未映射/空闲"，于是 `mmap` 的地址分配器可以返回落在 2 MiB 共享窗口内的区间；`ensure_table` 随后把 huge PDE 展开成 512 个 `PTE_USER|PTE_WRITABLE` 叶子，**丢掉 `PTE_SHM` 标记**。后果：(a) `MAP_SHARED` 区域在 fork 时被 COW 私有化；(b) `free_subtree` 因 `PTE_KSHARED` 拒收这 512 帧 → 进程退出时物理内存泄漏；(c) `PTE_GLOBAL` 丢失。
> **修**：huge 覆盖的 VA 必须视为"已占用"；`ensure_table` 拒绝拆分已被用户占有的 huge 条目。

**C-03 PMM 锁 → heap 锁 与 heap 锁 → PMM 锁 的 AB-BA 死锁** — `src/core/memory/pmm.rs:139,364`，`src/core/memory/heap.rs:157`
> PMM 锁持有期间调用 `alloc::format!`（→ heap 锁）；`LockedHeap::alloc` 持 heap 锁时调用 `pmm::alloc_frames`（→ PMM 锁）。违反 `docs/CONCURRENCY.md` §7 规则 3/4。
> **修**：探针字符串用栈缓冲区 `core::fmt::Write` 格式化，绝不在 PMM 锁内分配。

**C-04 `unmap_user_pages` 泄漏 swap slot 及其物理帧** — `src/core/memory/vmm_user.rs:656-660`
> `PTE_SWAPPED` 页的 `PTE_PRESENT == 0`，被 `continue` 跳过，从不调用 `drop_slot`。对比 `free_subtree`（`vmm_user.rs:779-786`）会正确 drop。`munmap`/`exec` 后该 swap 槽与 4 KiB 帧永久泄漏，且该 VA 区间再也分配不出去。
> **修**：`PTE_PRESENT == 0` 分支里检测 `PTE_SWAPPED` 并 `drop_slot`。

**C-05 `clone_subtree` 丢弃换出页 → 子进程看到全零** — `src/core/memory/vmm_cow.rs:33-35`
> 换出页 `PRESENT==0`，被跳过；子进程首次触碰该 VA 时走缺页路径，拿到一块**新的匿名零页**。fork 后子进程读到的是零而非父进程数据（静默数据损坏）。
> **修**：显式处理 `PTE_SWAPPED` 条目。

### 1.2 调度器与并发

**C-06 `SpinLock::try_lock` 失败路径用 `sti` 而非恢复原标志** — `src/core/sync/spinlock.rs:42-45`
> 成功路径用 `popfq` 恢复，失败路径却裸 `sti`。所有 IRQ 上下文调用者（`process::try_with_table`、`peek_due_try`、`remove_top_if`、`cancel_for_try`）在锁被竞争时都会命中该分支 → **中断处理程序内 IF=1** → 定时器 IRQ 嵌套进入设备 IRQ 处理程序 → 在中断处理程序中间切换 CR3/TSS/内核栈 → 栈损坏。
> **修**：失败路径改为 `push saved_flags; popfq`。

**C-07 `tick()`（IRQ 上下文）取阻塞式进程表锁** — `src/core/scheduler/sched.rs:591,1521-1530`
> `tick()` 里其他 PROCS 访问都用 IRQ 安全的 `try_with_table`，唯独 `fifo_holds_cpu()` → `current_sched_class()` → `process::with_table()` → `PROCS.lock()`（cli + 无限自旋）。
> **死锁路径**：`sched::yield_current()` 结尾 `sti; hlt`，之后所有阻塞路径都带 IF=1 运行并持有 PROCS → 100 Hz tick 抢占它 → IRQ 里自旋等同一把锁 → **永久死锁（中断关闭）**。
> **修**：`fifo_holds_cpu()` 改用 `try_with_table`，锁忙即视为"未持有 CPU"。

**C-08 改优先级时可能把同一线程重复入队到两个 runqueue** — `src/subsystem/syscall/sys_proc.rs:42-45,160-164`
> `rq_remove` 只作用于**当前 CPU** 的队列，`rq_enqueue` 也只入当前 CPU；返回值被丢弃。线程通常挂在 `t.last_cpu` 上 → 移除失败 → 同一 `(pid,tid)` 同时存在于两个 CPU 的队列 → 两个 CPU 同时 pop 出同一线程 → **两核跑同一内核栈**。
> **修**：改用跨核 `rq_remove_all`，失败则放弃重新入队。

**C-09 `reap()` 释放仍在运行的线程的内核栈与页表** — `src/subsystem/process/process_table.rs:222-254`
> `process::exit()` 只把线程标为 `Exited`，不停 siblings、不等待。父进程 `wait()` 看到僵尸即 `free_user_pd()` + `free_frames(kernel_stack)`。别的 CPU 上正在跑的线程 → #PF 或双核共栈。
> **修**：释放前先 quiesce（停所有非当前线程并等其 `Exited` 确认）。

**C-10 AP 启动竞争：共享 `ApBootData` → 两个 AP 共用一个内核栈** — `src/core/arch/smp.rs:163,184-188,238-244`
> AP 在**第一条指令**就 `AP_ONLINE_COUNT.fetch_add(1)`，但很久之后才读共享 boot block 的 `stack_top`；BSP 等到 online 计数增加就返回并为下一个 AP **覆写**该 block → AP#1 读到 AP#2 的栈顶 → 两核共栈、TSS `rsp0` 错。
> **修**：每个 AP 一份 boot block；或让 trampoline 把 `stack_top` 传进 `ap_main`。

**C-11 优先级继承 handoff 唤醒丢失 → 互斥锁永久锁死** — `src/core/sync/mutex.rs:245-282,298-326`，`src/core/scheduler/sched.rs:1308`
> 等待者先 `inner.waiters.insert(...)`，之后才在 `yield_current()` 里变成 `Blocked`。若 owner 在这个窗口释放锁，`wake_one` 只唤醒 `state == Blocked` 的线程 → **什么都没唤醒**，锁保持 `locked=true` 且 `handoff_to=Some(waiter)` → 该互斥锁此后永久死锁。
> **修**：先把线程置 `Blocked` 再发布到 waiters。

**C-12 `Condvar::wait` 同样的丢唤醒窗口，且等待者永不移出队列** — `src/core/sync/condvar.rs:33-53`
> （a）`notify_one` 在 push 与状态切换之间取走条目但唤醒失败 → 等待者永远睡着且队列里已无它。（b）除 `notify_one/notify_all` 外从不从 `waiters` 摘除 → 条目泄漏，后续 `notify_one` 打到不再等待的线程。
> **修**：先置 `Blocked` 再入队；`wait()` 返回时移除条目。

**C-13 `exit()` 不把线程移出 runqueue** — `src/subsystem/process/process_table.rs:160-209`
> `docs/CONCURRENCY.md` §4 明文规定 "block/exit 必须出队"。残留条目抬高 `RunQueue::count`（负载均衡指标），且可被"复活"：`reap_exited_threads` 复位线程槽后新线程复用同一 `tid`（`sys_proc.rs:636` `thread.tid = slot as u32`）→ 同一 `(pid,tid)` 重复入队 → 复现 C-08 的双核同栈。
> **修**：`exit()` 内对每个线程调用 `rq_remove_all`。

**C-14 `sigaction` 不校验 handler 地址 → 一次系统调用停内核** — `src/subsystem/syscall/sys_signal.rs:347-359,616`
> `handler` 是任意 `u64`，直接写进 `f.rip` 后 `iretq`。非规范地址在 ring 0 的 `iretq` 上触发 `#GP` → `exc_gp` 见 `f.cs & 3 == 0` → `crash_dump()` + `hlt` → **整机停机**。
> **修**：拒绝超出 `[USER_BASE, USER_MAX)` 的 handler。

**C-15 `PTRACE_ATTACH` 无凭据检查 → 非特权用户可提权到 root** — `src/subsystem/syscall/sys_ptrace.rs:68-88`
> 只校验"我是父进程"。而系统**实现了 setuid exec**（`sys_proc.rs:1575-1589` 设 `creds.euid`）：非特权用户 exec 一个 setuid-root 程序后，其子进程是 root，父进程仍非特权 → `PTRACE_ATTACH` 成功 → `PTRACE_POKEDATA` 可读写 root 子进程的地址空间 → 完全 root 沦陷。
> **修**：目标 `euid/egid` 与调用方不同则拒绝。

**C-16 `PTRACE_GETREGS/SETREGS` 无 tracer 身份校验** — `src/subsystem/syscall/sys_ptrace.rs:158,187`
> 只要求目标 `trace_mode == 2`，不像 `CONT/SYSCALL/DETACH` 那样要求 `p.tracer == me` → **任意**进程可读写**任意**被跟踪进程的寄存器快照（跨用户寄存器泄露）。
> **修**：两处 `find()` 加 `&& p.tracer == sched::current_pid()`。

### 1.3 系统调用与 ABI

**C-17 `sendto` 按用户长度无界分配内核内存** — `src/subsystem/syscall/sys_socket.rs:175`
> `check_user_ptr(buf, len)` 只拒绝 `buf+len > USER_MAX`（128 TiB）。用户传 `len = 0x1000_0000_0000` → `alloc::vec![0u8; len]` → 内核 `#[alloc_error_handler]` 是 `panic!("kernel OOM")` + `panic="abort"` → **整机 abort**。任何非特权进程一次调用即可 DoS。
> **修**：对 `len` 夹上限（如同 `sys_read` 的 32 KiB、`sys_ioq` 的 4096）。

**C-18 `SYS_PROC_INFO` 的 cwd 字段越界 → 内核 panic** — `src/subsystem/syscall/sys_proc.rs:1971-1972`
> `rec` 是 184 字节，cwd 字段只有 `[60..184)` = 124 字节，代码却用 `min(127)` → `rec[60..187]` panic（`panic="abort"`）。攻击路径：非特权用户 `chdir` 到 125 字符路径 → root 的 `sysmgr` 轮询 `/proc` 时崩溃整机。
> **修**：`min(124)`。

**C-19 `sigreturn` 不清除 TF → 用户可把内核骗进无认证 GDB stub** — `src/subsystem/syscall/sys_signal.rs:408`，`src/core/arch/idt_entry.rs:380-389`
> 校验掩码只挡 RF/VM/AC/ID（bit 12/13/14/17），**不含 TF（bit 6）**。信号帧完全由用户控制 → 恢复 TF → 下一条用户指令触发 `#DB` → ring-3 的 `#DB` 被路由进 `gdbstub::enter_full`。该 stub **无任何认证**，提供 `m`/`M` 读写任意内核内存，且 `recv_packet()` 永久阻塞 → CPU 卡死在 ring 0。
> **修**：`sigreturn` 拒绝/清除 TF；并禁止 ring-3 陷阱进入内核 GDB stub。

**C-20 `SYS_CAP_CLONE` 不给 File/Socket/TimerFd/Pty 加引用 → 陈旧 fd / 跨文件读写** — `src/subsystem/syscall/sys_ipc.rs:918-925`
> `CapObject::File` 的 cap 带 `CAP_DUP`，克隆成功后新 cap 指向同一个全局 `vfd` 但**没有加 vfs 引用计数**（正确实现是 `sys_io::cap_dup` → `vfs::dup()`）。随后 `SYS_CLOSE` 释放全局槽位 → 另一进程 open 复用该槽 → `SYS_READ` 读到**别的进程的文件**。Socket/TimerFd/Pty 同理。
> **修**：改用 `super::sys_io::cap_dup(&entry.object)`。

**C-21 `mmap()` 用**用户** fd 而非解析后的全局 fd 查 node id** — `src/subsystem/syscall/sys_mm.rs:406-413`
> 上一步已正确把用户 fd 翻译成全局 `vfd`，但紧接着 `crate::vfs::fd_node_id(fd as usize)` 用的是**用户** fd。`fd_node_id` 索引全局 `FDS` 表 → 取到另一个全局 fd（通常是别的进程的文件）的 node id → mmap 用错误文件的 node 填充页 → **跨文件数据泄露**。
> **修**：改用 `fd_node_id(vfd)`。

**C-22 `execve` 在地址空间提交点**之后**仍可能返回错误** — `src/subsystem/syscall/sys_proc.rs:1647-1650`
> 到该行时已完成 `switch_pd` + `free_user_pd(old)` + 替换 `page_dir` + 清 VMA + 重置 TLS/信号；此时 `entropy::fill` 失败返回 `ENOMEM` → 旧镜像在新（已释放）地址空间里恢复执行 → RIP 指向未映射内存 → SIGSEGV，进程处于半迁移状态。
> **修**：把 entropy 填充挪到 `switch_pd` 之前，或失败时不致命。

### 1.4 文件系统与块缓存

**C-23 `blkcache::write_at` 多块写入 panic，且循环内重复写整块** — `src/core/blkcache.rs:934,944,927`
> （a）`e.data` 是 `[u8; 4096]`，但 `e.data[0..buffer.len()]` 在 `buffer.len() > 4096` 时越界 panic（`panic="abort"`）。`redoxfs_disk.rs:78` 原样透传 FS 的多块 buffer → 必触发。（b）循环内 `phys_write(vol, number, buffer)` 传的是**整个 buffer**，而 `number = block + i` → 第 i 轮把整个 buffer 重写到 LBA `block+i` → **重叠写**，最终内容错乱。
> **修**：按块切片 `buffer[i*BLOCK..(i+1)*BLOCK]` 传入。

> 另有（已单列于 HIGH）：`blkcache::write_at` 的缓存命中判断只看 `e.number` 不看 `e.vol` → 跨卷缓存投毒（见 H-07）。

### 1.5 驱动与引导

**C-24 `put_pixel_at` 行偏移漏乘 4 + 无边界裁剪 + 非 volatile** — `src/modules/graphics/vga.rs:147-149`
> `base + y * self.stride + x * 4`：正确的字节偏移是 `(y*stride + x)*4`，行项少了 `*4`（对照 `put_pixel` `vga.rs:134`）。双缓冲路径（`vga.rs:166,188`）写出的第二缓冲是 1/4 步距的乱码；若单元网格超出帧缓冲宽度还会越界写。
> **修**：`base + (y*stride + x)*4`，并像 `put_pixel` 一样裁剪 + `write_volatile`。

> **说明**：另一份审计把 `fb_blit`（`vga.rs:947`）判为"地址大 4 倍"。经复核**该判断不成立**——`fb.pixels` 来自 `phys_win()`，是**字节地址**（`vmm.rs:27` 返回 `*mut u8`），`fb_blit` 的字节偏移计算正确。真正的错在 `put_pixel_at`。

**C-25 IDT 缺向量 69，virtio-net 收到第一个包即停内核** — `src/core/arch/idt_setup.rs:111`，`kmods/virtio_net/src/driver.rs:674,681`
> `set_handler` 只装到 68；virtio-net 把 MSI-X vector 69 写进设备表并解屏蔽。向量 69 无 IDT 项 → `#GP`（error code 6）→ ring 0 → `exc_gp` → `crash_dump()` + `hlt` → **内核停机**。`idt_entry.rs:302-306` 里存在 `69 =>` 分支，证明该向量本应工作。
> **修**：补 `set_handler(69, …)` 及对应 stub。

**C-26 virtio-blk `flush_cache` 永久泄漏 2 个描述符却把 `free_count` 加回** — `kmods/virtio_blk/src/driver.rs:543-547`
> 完成路径没有像 `submit()` 那样把 `d0/d1` 链回 free list，但 `free_count += 2`。free list 每 flush 少 2 个而计数不变 → 约 32 次 flush 后 `desc[63].next == 0xFFFF` → 下次 `submit()` 写 `desc[65535].addr` → **描述符表外 16 字节写**（内核内存破坏）。每次 fsync 触发一次。
> **修**：完成路径按 `submit()` 同样方式归还链表。

**C-27 virtio-blk 从不上报磁盘容量 → 选它做根盘则根卷 0 字节不可挂载** — `kmods/virtio_blk/src/driver.rs:399-406`
> `read_capacity()` 恒返回 0 → `store_sectors(Root) = 0` → `volume_block_limit(Root) = 0` → `read_at/write_at` 全部 `Err(())` → 系统不可挂载。
> **修**：从 virtio-blk 设备配置空间（BAR 偏移 0 的 `capacity: u64`）读取。

**C-28 virtio-net 把 MSI-X 表写到错误的 BAR 物理地址** — `kmods/virtio_net/src/driver.rs:660-661`
> `let bar_reg = 0x10 + cap.table_bir * 4; read_bar(bus, dev, fun, bar_reg)`：本文件的 `read_bar` 接收 **BAR 索引**并自己算 `0x10 + idx*4` → 双重计算。`table_bir==0` 时实际读到的是 **BAR4**（偏移 0x50）→ MSI-X 表写到别的设备的 MMIO 区 → 中断永不到达。
> **修**：`read_bar(bus, dev, fun, cap.table_bir)`。

### 1.6 用户态运行时与 fpm

**C-29 `pthread_join` 释放仍在运行的线程的栈与记录** — `userspace/libs/libsystem/src/impl_x86_64.rs:2058-2071,2134-2136`
> 线程在**还在自己栈上执行** `futex()`/`clear_thread_specific()`/`SYS_thread_exit` 时就把状态发布为 `PTHREAD_FINISHED`；joiner 看到即 `munmap(stack)` + `free(record)` → 工作线程在已 unmap 的栈上执行 → SIGSEGV；同时 `free(record)` 后线程仍在解引用 `(*record).state` → **use-after-free**，且 `FUTEX_WAKE` 打向已回收地址。
> **修**：把 "FINISHED" 的发布挪到线程真正退出之后（内核侧发死亡通知），且在确认死亡前不得 munmap/free。

**C-30 `pthread_detach` 同样的竞态；detached 线程泄漏 64 KiB 栈** — `impl_x86_64.rs:2059-2061,2140-2156`
> （a）在运行中被 detach 时，`__forma_pthread_start_inner` 看到 `state == PTHREAD_DETACHED` 就**不再**设 FINISHED → 无人回收 record、无人 unmap 栈 → 每个 detached 线程泄漏一份 64 KiB 栈 + VMA。（b）detach 时若线程刚发布 FINISHED，同样会 unmap 正在使用的栈。
> **修**：栈与 record 的释放统一移到"线程已退出"的路径。

**C-31 `fpm system upgrade` 从不校验 `.desc` 签名 → 任意 root 代码执行** — `fpm/fpm-core/src/desc.rs:72`，`fpm/fpm-cli/src/main.rs:697-701`
> `UpdateDesc` 里根本没有 `key_id`/`epoch` 字段（设计文档 `fpm/docs/fpm-format.md:215` 要求"先验签"），`validate_update_desc` 只检查 `signature.is_empty()`。`plan::execute` 随后按 desc 指定的路径安装任意 `.fap`/`.frp` 并向 `/Config/` 写任意 JSON；嵌套包也因为 `install_options()` 默认 `key: None` 而**不带签名**被接受。
> **修**：`UpdateDesc` 加 `key_id`/`epoch`，在 `plan::compile` 前用本地信任根验签；无信任根时硬失败。

---

## 2. HIGH（52 条）

### 2.1 内存 / VMM

| # | 位置 | 问题 |
|---|---|---|
| H-01 | `vmm_user.rs:718-760` | `protect_user_pages` 在循环中途失败返回，但**前面几页的权限已被改掉** → 半应用状态 |
| H-02 | `vmm_user.rs:479` | `map_user_huge_frame` 的 `virt + HUGE` 未做溢出检查，可绕过 `USER_MAX` 判定 |
| H-03 | `vmm_user.rs:68-99,171-180` | `ensure_table` 建的中间页表在 `map_user_pages` 部分失败时**不回收** → 页表帧泄漏 |
| H-04 | `vmm.rs:561-564` | `shared_file_frame_insert` 命中已有节点时 `dec_refcount` 一个 refcount=0 的新帧（空操作），却让调用方映射**自己的私有帧** → `MAP_SHARED` 语义失效 |
| H-05 | `heap.rs:174,190` | 堆扩展帧数打包进 `u32` 高 16 位，>65535 帧（>256 MiB）时截断 → 释放时只还回一小部分帧 → **约 256 MiB 物理内存泄漏** |
| H-06 | `vmm_access.rs:5-36` | `translate()` 不检查 `PTE_USER` → 用户 PD 里可解析到内核直映（`pml4[256..512]`）→ 目前靠调用方兜底，差一个检查即可被利用 |
| H-07 | `blkcache.rs:932-946,1113-1121` | 缓存写路径命中判断只比 `e.number` 不比 `e.vol` → **跨卷缓存投毒**：卷1 的写落进卷0 的缓存条目，后续回写把数据盘内容写进根卷 |
| H-08 | `blkcache.rs:688-703` | 快照 CoW 日志追加无容量上限检查 → `write_idx` 越界，**写到日志区之外**（破坏后续分区） |
| H-09 | `blkcache.rs:633-639` | `log_blocks == 0` 时 `cap: (log_blocks - 1) / 2` 下溢为 `u64::MAX` → 快照可写满整卷 |
| H-10 | `blkcache.rs:813,863,242` | 块号加法溢出可绕过卷容量检查 → 越界设备读写（AHCI 侧 5 秒超时 + 端口中毒） |
| H-11 | `blkcache.rs:64-77` | `BSet::insert` 无装载因子检查 → 哈希表满时**死循环**（持锁 + 关中断）→ 整机挂死 |
| H-12 | `swap.rs:28-32,56-72,171-234` | 整个 swap 子系统是**无同步的 `static mut`**，`swap_out_pass`（持进程表锁）与 `swap_in`/`free_slot`（不持锁）并发访问 → 槽位撕裂 → 双 free / 信息泄露 |
| H-13 | `swap.rs:178-203` + `lz4.rs:139` | `swap_in` 不清零目标帧，且不校验解压长度 == PAGE_SIZE → 用户页残留**上一个占用者的内核数据** |
| H-14 | `pmm.rs:409` + `vmm_user.rs:840,853` | `count_table_page` 计数不平衡：建 3 张表只 +0，销毁 -3 → fork/exec 页表泄漏探测器数据失真 |

### 2.2 调度器 / 进程 / 信号

| # | 位置 | 问题 |
|---|---|---|
| H-15 | `mutex.rs:298-310` + `sched.rs:1479` | `clear_boost` 把 `prio_boost` **整体清零**，而不是只扣本锁的份额 → 线程仍持有别的锁时优先级被错误降级，PI 链断裂 |
| H-16 | `mutex.rs:48,54-86,208-237` | PI 链深度上限 off-by-one（`depth > 8` 实际允许 9 跳）；`LOCK_OWNERS` 条目永不删除；`lock_spin` 不清 owner → 过期 owner 被误加 boost |
| H-17 | `sched.rs:175-188` | `RunQueue::remove` 用 `swap_remove` → 破坏"带内 FIFO"并让 `vruntime` 排序失效（`partition_point` 要求有序） |
| H-18 | `sys_signal.rs:416-459` | `sigreturn` **先**写回 `rip/rsp/rflags` 与全部 GPR 并恢复 `sig_blocked`，**再**做 FPU 合理性检查 → 校验失败时上下文已被半改写 |
| H-19 | `ipc/signal.rs:154-180` | `wake_signal_waiters` 扫描到第一个匹配就 `return`：先命中通用 poll 等待者就会**放弃真正的信号等待者** → 该等待者永不被唤醒 |
| H-20 | `sched.rs` 多处 | **锁序倒置**：level 1（runqueue）在持有 level 2（进程表）时获取，违反 `docs/CONCURRENCY.md` §2 |
| H-21 | `sched.rs:806-837` | 亲和性不匹配时把同一线程**重复入队最多 4096 次**并发 4096 个 IPI |
| H-22 | `sys_proc.rs:657-680` | `reap_exited_threads` 用 `Thread::empty()`（`tid=0`）复位 → 同一进程内出现**重复 TID** → 调度查找命中错误线程 |
| H-23 | `sched.rs:1712-1781` | 负载均衡/偷取迁移线程后**不更新 `last_cpu`** → 唤醒又被拉回旧 CPU，迁移被撤销 |
| H-24 | `sched.rs:1756-1760` | `steal_work` 在本 CPU 有活时返回 false → `idle_wakeup_check` 不执行 → 本地可运行线程要等下一个定时器（~10 ms 延迟） |
| H-25 | `sched.rs:845-860` | `SIG_ARMED` 是**全局**而非 per-CPU → 多核下信号"立即执行"保证丢失 |
| H-26 | `sched.rs:1198-1223` | `block_current_ticks` 先装定时器再出队 → 定时器可在两步之间触发并把线程入队，随后又被 `rq_remove_all` 删除 → 线程 Runnable 但不在任何队列 → 永不再运行 |

### 2.3 系统调用

| # | 位置 | 问题 |
|---|---|---|
| H-27 | `sys_ipc.rs:887-897` | `SYS_CAP_CLOSE` 从不释放 `File`/`Socket`/`TimerFd`/`Pty` 对象（正确析构在 `sys_io::cap_close`）→ 全局 fd 表**永久泄漏** |
| H-28 | `sys_socket.rs:38-42` | `recvfrom` 把 `addrlen`（**长度**）当**指针**传给 `copy_to_user` → 在用户地址 `addrlen` 处写 4 字节；调用方的 `socklen_t` 从不更新 |
| H-29 | `sys_fs.rs:1444-1468` | `fcntl(F_DUPFD)` 无 `FD_LIMIT` 校验且忽略 `set_fd_entry` 失败 → 单次调用可让每进程 cap 表涨到 100 万项（内存耗尽）；`newfd as i32` 还可能返回**负 fd** |
| H-30 | `sys_fs.rs:978,1008` | `write()` 每次最多传 4096 字节且**不循环**（读路径却循环）→ 单次 `write(2)` >4 KiB 静默丢数据；libc 侧也不重试 |
| H-31 | `sys_pgrp.rs:58-61` | `setpgid` 只校验同会话，POSIX 要求"仅限自身或子进程" → 会话内任意进程可劫持作业控制组 |
| H-32 | `sys_poll.rs:334-339` | `poll()` 静默截断 `nfds > 32` → 多出的 32 个 fd 的 `revents` **从不写回**，调用方读到陈旧值 |
| H-33 | `sys_poll.rs:526-529` | `select(timeout=NULL)` 在 ring 0 **忙等自旋**（开了中断、永不让出）→ 单核整机被一个进程占死 |
| H-34 | `sys_signal.rs:347-359` | `sigaction` 存未校验的 handler 地址（与 C-14 同源，用户态侧被 `H-3` 放大） |

### 2.4 文件系统

| # | 位置 | 问题 |
|---|---|---|
| H-35 | `exfat_fs.rs:851` | `truncate` 收缩路径把 **FAT[0]**（媒体描述符 `0xFFFFFFF8`）写成 EOC → **卷头损坏**，其它驱动拒绝挂载 |
| H-36 | `exfat_fs.rs:832-860` + `:83-86` | `truncate` 增长分支不分配簇，`first_cluster` 保持 0 → `cluster_byte_off(0)` 里 `0u64-2` 下溢 → **任意 LBA 读** |
| H-37 | `exfat_fs.rs:1207-1229` | `mkfs_exfat` 的分配位图只写 1 个簇（4 KiB），而根目录声明真实长度 → >128 MiB 卷的分配状态写进**数据簇** → 同一簇被分配两次 → 数据损坏 |
| H-38 | `fat32_fs.rs:405-426` + `exfat_fs.rs:1016-1039` | `readdir` 用同一个计数器既数"跳过"又数"已输出" → 调用方按 delta 累加 → **目录条目大量丢失**（`ls` 漏文件） |
| H-39 | `redoxfs_fs.rs:1141-1180` | `resize()` 把**块数**写进 `header.size`（该字段单位是**字节**）→ 文件系统看起来小了 4096 倍；且从不设 `header_changed`（`Transaction::sync` 直接 return，**根本没落盘**）；分配器的 shrink 未做水位检查 → 破坏空闲树。`SYS_RESIZE` **无特权校验** |
| H-40 | `redoxfs_fs.rs:966-977` | `ftruncate` 按用户给的 `len` 做 `vec![0u8; len]` → 1 TiB 请求 → 内核 OOM **abort** |
| H-41 | `exfat_fs.rs:110-117` | `io_lock` 被创建、被传入，但**从未加锁** → 并发分配簇竞争 → 两个文件共享一个簇 |
| H-42 | `exfat_fs.rs:665-691` | `update_stream_ext` 只读写 `e[1]*32`，而 EntrySet 是 `(e[1]+1)*32` → 校验和覆盖不全 → **盘上元数据非法** |
| H-43 | `exfat_fs.rs:749` | 写路径 `offset + data.len()` 未检查溢出 → `lseek` 到 `u64::MAX-4` 后写入 → `end` 回绕 → 文件长度变乱码 |
| H-44 | `fat32_fs.rs:241` / `exfat_fs.rs:114` / `redoxfs_fs.rs:741` | 全局 `SpinLock`（cli）**跨磁盘 I/O** 持有 → 关中断做完整次磁盘传输；违反 `CONCURRENCY.md` §1/§7 |
| H-45 | `vfs.rs:99-107` | `/System` 只读保护是**字符串前缀**判断 → 用户建一个指向 `/System/bin` 的符号链接即绕过 |
| H-46 | `sys_fs.rs:719` + `redoxfs_fs.rs:1004` | `O_CREAT` **完全忽略 `mode` 参数**（`openat` 的第 4 参数被丢弃）→ 文件恒为 0644（`mkdir` 却正确应用 umask，不一致）→ 私密文件世界可读 |
| H-47 | `exfat_fs.rs:980` | `rename` 按盘上 `data_len` 分配缓冲 → 损坏卷可声明 `2^60` → 内核 OOM abort |
| H-48 | `volumes.rs:204` | `close_volume()` 在持有 `VOLUMES` 锁时调用（该文件自己写明"绝不跨 I/O"）→ 自旋锁重入自死锁风险 |

### 2.5 IPC / 架构

| # | 位置 | 问题 |
|---|---|---|
| H-49 | `ipc/port.rs:462-481` | 抢占端口的**带宽老化**：`band_served[]` 只在 dequeue 时更新，从不在 enqueue 时更新 → 开机 1 秒后 `now - 0 > 100` 恒成立 → **优先级顺序完全颠倒**（实时带被普通带饿死）。单元测试因运行在开机 1 秒内而通过 |
| H-50 | `ipc/port.rs:598-604` + `sys_ipc.rs:220-247` | cap 数量"先窥后取"两次独立加锁，且 `pick_band` 依赖时间 → 两次可能选到不同带；消息带的 cap 多于预留时 `zip()` 静默**丢弃 cap 而不 `cap_release`**（对象永久泄漏），少时**泄漏 fd 槽位**并返回全零索引 |
| H-51 | `arch/idt_setup.rs:93,87` | `#GP`(13) 与 `#UD`(6) 装成**陷阱门**（IF 保持置位），而它们的处理程序会切换内核栈（`mov rsp` + 15 次 pop + `iretq`）→ 定时器 IRQ 落在中途 → 内核栈损坏 |
| H-52 | `arch/idt_entry.rs:151-156` | 陷阱/系统调用入口未 `sub rsp,8` → 与 System-V 的 16 字节对齐约定差 8 字节 → 任何 `movaps` 对齐栈槽 → `#GP` |
| H-53 | `ipc/port.rs:402-411` + `sys_ipc.rs:173-179` | Stream 模式 `port_enqueue` **静默截断**负载却返回成功（无字节数返回通道）→ `port_send` 报"全发成功"，实际丢掉 90% |
| H-54 | `ipc/namespace.rs:308-323` | `notify` 持 `WATCHERS` 自旋锁（关中断）调用 `port_enqueue` → 违反"IRQ 自旋锁内禁止取 level≥1 锁" |
| H-55 | `ipc/shm.rs:399-413` | `shm_resize` 持 IPC region 锁（level 5）时取 PMM 锁（level 3）→ **锁序倒置** |
| H-56 | `ipc/pty.rs:204-230` | 非控制台 PTY 可占用槽位 0 → 之后控制台 PTY 永远分配不到 → **无 shell 可用** |
| H-57 | `ipc/fifo.rs:28-41` | `fifo::register` 覆盖已有条目但**不关闭旧端口** → 旧端口 `recv_refs` 永远为 1 → 端口与消息永久泄漏 |
| H-58 | `ipc/timerfd.rs:222-239` | 周期定时器**丢��记到期次数**：N 次到期只报 1 → 超时检测失效 |
| H-59 | `ipc/timerfd.rs:124-139` | `timerfd_arm` 的 disarm 分支注释说"保留历史到期次数"，代码却无条件 `expirations = 0` → 阻塞中的读者丢到期事件 |
| H-60 | `ipc/timerfd.rs` + `sys_time.rs:170-217` | `timerfd_settime` 重新 arm（更早的截止点）**不唤醒**已阻塞的读者 → 延迟或丢失唤醒 |
| H-61 | `sys_fs.rs:1026-1030,1054-1058` | 端口写满返回 `EAGAIN` 被映射成 `EPIPE`；PTY 写满返回 `EIO`（**杀进程**）→ 慢读者杀死写者 |
| H-62 | `ipc/port.rs:496-502` | `port_requeue_front` 按**全长**加回 `queued_bytes`（dequeue 只减未消费部分）→ 数值单调漂移 → 管道永久"满" |

### 2.6 驱动 / 用户态 / 工具链

| # | 位置 | 问题 |
|---|---|---|
| H-63 | `kmods/virtio_gpu/src/driver.rs:1206-1218` | `fence_map[elem.id as u16]` 用**设备提供**的 id 索引 16 项数组 → 越界读 + 越界**写** → Controller 结构内存破坏 |
| H-64 | `kmods/virtio_net/src/driver.rs:754-758` | RX 完成路径用未校验的 `elem.id` 索引 48 项 `rx_buf_va`；`len` 未夹到 `PKT_BUF-NET_HDR` → 野指针解引用 + 越界读 |
| H-65 | `kmods/xhci/src/driver.rs:327-353` | xHCI 命令环**永不回绕**（63 次后永久失败）；门铃**写常数 0** 而非生产者索引 → 规范控制器不推进 |
| H-66 | `kmods/xhci/src/driver.rs:1206-1219,1348-1349` | MSC 暂存页只有 4 KiB 但 `dlen` 未夹 → 超长拷贝**破坏内核内存**；`usb_write` 里 `tmp[..buf.len()]` 直接 **panic** |
| H-67 | `kmods/xhci/src/driver.rs:135-140` | MSI-X 表 BIR 取自**错误的位域**（`tbl >> 29` 而非 `tbl & 0x7`）→ BAR 判断错误 → 中断不达 |
| H-68 | `kmods/virtio_blk/src/driver.rs:492-508` | 忽略 `count`，按 `buffer.len()` 分块 → 末块可能不是 512 的倍数（违反 virtio 规范） |
| H-69 | `kmods/virtio_blk/src/driver.rs:468-490` | 提交超时时**不归还描述符也不同步 `last_used`** → 下一次提交把**旧完成**当成新结果 → 完成错配 |
| H-70 | `src/core/kmod.rs:332-340` | `irq_dispatch` 在持有 hook 表自旋锁（关中断）时调用 kmod 的 IRQ 处理器 → 同 CPU 自锁死；且把驱动锁嵌在核内锁里 |
| H-71 | `src/core/kmod.rs:692-706` | `Vec::with_capacity` + `set_len(capacity)` → 把**未初始化堆内存**标为已初始化交给 ELF 解析器 → UB + 非确定解析 |
| H-72 | `impl_x86_64.rs:1710-1713` | `sched_yield()` 是**空实现**（返回 0，不调 syscall）→ `std::thread::yield_now()`、libdsm 文档里的 busy-poll 策略全部变成纯自旋 → 单核上可饿死被等线程 |
| H-73 | `impl_x86_64.rs`（约 30 处） | **大量 syscall 包装返回裸负 errno 而非 `-1`+`errno`**（`mkdir`/`unlink`/`rename`/`execve`/`chdir`/`lseek`/`ftruncate`/`ioctl`/`chmod`/`symlink`/`readlink`/`mmap`/`munmap`/`brk`/`nanosleep`/`setuid`…）→ Rust `std` 的 `cvt()` 只认 `-1` → **失败被当成成功**（`fs::create_dir` 对不存在的目录返回 `Ok(())`） |
| H-74 | `impl_x86_64.rs:545-565` + `sys_signal.rs:356-358` | `sigaction` 返回的旧 handler 被内核 `old as i32` **截断到 32 位**（用户地址 ≥4 GiB）→ 链式信号处理跳到 `0x1234` 之类的野地址 |
| H-75 | `impl_x86_64.rs:474-485` + `syscall.rs:775` | `fchownat` 的 `flags` 参数被丢弃（用了 `syscall4`），内核从**未初始化的 `r8`** 读 flags → `AT_SYMLINK_NOFOLLOW` 语义由寄存器垃圾决定 |
| H-76 | `impl_x86_64.rs:213-230` + `sys_fs.rs:1076` | `SYS_OPEN` ABI 不带 `mode` → `open(path, O_CREAT, 0600)` 建的文件是 **0644**（世界可读） |
| H-77 | `Cargo.lock` + `rust-toolchain.toml` | **`cargo check` 开箱即失败**：`redoxfs 0.9.1` 依赖树里的 `endian-num 0.1.2` / `typenum 1.20.1` 在当前 nightly 上分别报 3128 / 112 个编译错误。`rust-toolchain.toml` 只写 `channel = "nightly"` 未钉日期 → AGENTS.md 规定的验证命令目前跑不通 |

---

## 3. MEDIUM（97 条，节选）

<details>
<summary>展开</summary>

**内存**：`vmm_user.rs` `map_user_huge_frame` 溢出（H-02 同族）；`vmm_audit.rs` 审计钩子未覆盖 swap/huge 路径；`mem.rs:15` `memmove` 重叠判定 `src + n` 可溢出；`vmm_access.rs:117` `write_user` 返回 `()`，静默截断（ELF 加载器忽略返回值 → 半加载镜像被当成功）；`pmm.rs:556,568` boot-info 区间算术未检查溢出；`vmm_kernel.rs:262` `aperture_phys` 乘法先溢出；`vmm.rs:471` `map_mmio_high` 加法溢出；`heap.rs` 0-size alloc 与 `align==0` 未特判。

**调度/信号**：`mutex.rs` PI 深度上限 off-by-one、`LOCK_OWNERS` 条目永不删（与 H-16 同族）；`sched.rs` `SIG_ARMED` 全局（H-25 同族）；`sys_proc.rs:1968` `SYS_PROC_INFO` 的 priority 恒为 0（用 `t.tid == p.pid` 匹配，但 `tid` 是槽位下标）；`sys_proc.rs:1952` name 字段用 `.min(32)` 而 `PROC_NAME_LEN == 16`（当前不可达，是潜在 panic）；`sys_signal.rs:367` `sigprocmask` 允许阻塞 `SIGSTOP`（POSIX 禁止）；`sys_signal.rs:416` 恢复的 `saved_blocked` 可含 `SIGKILL`/`SIGSTOP` 位；`sys_signal.rs` `SIG_DFL` 终止路径不置 `need_resched` → 僵尸进程继续跑用户代码；`ipc/signal.rs:48` `alloc_signal_id` 计数器回绕产生 id 0；`ipc/signal.rs:99` `refs.fetch_sub` 无零值保护 → 计数回绕 → 信号槽永久泄漏；`sched.rs:1796` `idle_wakeup_check` 在中断上下文取阻塞锁；`syscall.rs:389` `current_proc_slot()` 找不到时 `unwrap_or(0)` → 静默落到 idle 进程上操作。

**系统调用**：`sys_proc.rs:106-115` 同一 `sched_param` 结构里 priority 用 `from_ne_bytes`、deadline 用 `from_le_bytes`（混合字节序）；`syscall.rs:916-927` `SYS_FB_*` 用 32 位零扩展 errno，与其他 syscall 的 64 位符号扩展不一致 → 裸 syscall 调用方把 `0xFFFFFFEA` 当成功；`abi/src/lib.rs:366` `IOQ_OP_V2_SIZE` 注释写 40B 实际 32B；`sys_ipc.rs` `port_recv` **先出队再校验用户缓冲** → 拷贝失败时消息被丢弃且报成功（对端永远等不到回复）；`sys_time.rs` `SYS_FB_INFO` 文档与实现返回宽度不一致。

**文件系统**：`vfs_io.rs:112` `lseek(SEEK_END)` 吞掉 stat 错误 → 返回 0；`vfs_io.rs:75` `O_APPEND` 写后不把偏移设为 EOF；`vfs_lock.rs:140` `F_GETLK` 忽略请求的锁类型 → 读锁被判为冲突；`vfs_lock.rs:35` `file_key` 把路径截到 64 字节 → 不同文件锁冲突；`vfs_fd.rs:231-256,380` `openat` 用 fd 缓存的**路径**而非目录 inode → 父目录改名后解析到旧路径；`vfs_path.rs:162-235` 路径解析纯词法（`..` 在符号链接之前折叠）→ 与 POSIX 分歧，且使检查路径与使用路径不一致；`vfs_path.rs:103-123` `symlink_resolve` 对任何匹配前缀的路径重写（用户自建 `/etc` 即劫持映射）；`exfat_fs.rs:318-332` `walk_dir` 跨簇分支向预分配缓冲**追加** → 前段全零 → 条目解析为空名；`exfat_fs.rs:956-963` `unlink` 只标记 `e[1]` 个条目，末尾 Name 条目**仍然存活**；`service_fs.rs:216,225` 从 `Vec<u8>` 直接 `&*` 转型 `RecordHeader`/`SvcRspBody` → **未对齐引用**（UB）；`service_fs.rs:124` `INFLIGHT` 自旋锁跨 `port_enqueue`；`service_fs.rs:111` 重复的 `Err(EINVAL)` match 分支（死代码）；`filesystem.rs:145-166` 默认 `readdir_typed` 截断在 1024 字节 → **半个名字**被输出；`redoxfs_fs.rs:254-267` `normalize_path` 静默截断超长分量 → 路径别名；`fat32_fs.rs:350` `truncate` 忽略请求长度；`procfs.rs:589-601` 所有 procfs 文件 `ino == 2` → inode 身份失效（影响 `rmdir` 的 cwd 检查）；`vfs_path.rs` 路径分量允许 NUL 字节；`vfs_fd.rs:269` `dup` 的 refcount 是 `u16` 且饱和 → 65535 次后**永久泄漏**；`redoxfs_fs.rs:924` `bump_fs_gen()` 在写**之前**递增 → inode 缓存可缓存新世代下的旧 inode。

**IPC/架构**：`ipc/shm.rs:206-220` `shm_close` 引用计数下溢无保护 → 区域永久泄漏（`port.rs` 有正确守卫，`shm.rs` 没有）；`ipc/namespace.rs:196-201` `ns_close` 同样的下溢洞；`ipc/namespace.rs:135-151` 命名空间发布**不持有** port id 引用 → 服务项指向已销毁端口；`ipc/namespace.rs:88-101` 重名检测只看每个命名空间的**第一个**服务；`ipc/port.rs:433-450` `RtClass::Event` 逐带淘汰但深度检查是全局的 → 队列可无界增长；`ipc/port.rs:435-438` `Control` 类端口满时返回 `EAGAIN` 但 syscall 层**没有阻塞重试**；`ipc/port.rs:607-615` `port_writable` 对 Audio 端口用 4096 而实际限深 64 → `poll` 撒谎；`ipc/shm.rs:240-257` `shm_map_current` 对并发第二映射者返回 0（伪失败）；`ipc/shm.rs:118-124` `shm_free_frames` 无条件 `free_frame`（不检查 refcount 归零）；`ipc/port.rs:107-113,370-383` `PortMessage::drop` 无条件 `cap_release`，但 `cap_retain` 只在成功路径 → 提前 drop 会释放未持有的引用（当前潜伏）；`core/flight.rs:16-28` `static mut` 环形缓冲多 CPU 无同步 + 三次独立 store 可撕裂；`arch/ioapic.rs:44-58` 重定向表索引被截断到 8 位 → `gsi ≥ 120` 写错表项；`arch/percpu.rs:135-144` `init_ap` 构造别名 `&mut` + `get_unchecked_mut`（UB）；`arch/gdt.rs:80,100` TSS 的 I/O 权限位图基址为 0（指向 TSS 自身）；`arch/gdt.rs:269-274` `load_on_ap` 索引 `GDTS[cpu_id]` 无边界检查；`arch/idt_setup.rs:52-62` 全 IDT `ist:0`，TSS 的 7 个 IST 槽从未初始化 → `#DF` 变三重故障；`arch/idt_entry.rs:391-444` `#PF`/`#GP` 分支不可达（13/14 装的是 `exc_gp`/`exc_pf` 而非 stub），`G_PF_ERROR` 永远是陈旧值；`arch/idt_traps.rs:255-260` `exc_de`（向量 0）**必须**带 error code 参数却没带；`arch/gdt.rs` TSS `ist1..ist7` 未用。

**驱动/图形**：`vga.rs:819-823` 内核 console 用 `from_utf8` 整块判定 → 非 UTF-8 或跨块截断的多字节序列**整块丢弃**；`vga.rs` `put_pixel_at` 非 volatile → 帧缓冲写可能被合并/消除；`kmods/virtio_gpu/src/driver.rs:944-946` legacy virtqueue 布局不符合规范（avail/used 偏移应为 `16*qsz` / `16*qsz+4+2*qsz`）；`kmods/virtio_gpu/src/driver.rs:2613-2618` 双缓冲分配失败时映射**物理页 0**、伪造资源 id 999；`kmods/virtio_gpu/src/driver.rs:1454` `&EdidDetailedTiming` 未对齐引用；`kmods/ahci/src/driver.rs:1250-1275` `flush_cache` 忽略完成状态 → fsync 谎报持久性；`kmods/ahci/src/driver.rs:628-645` 超时后不 quiesce 端口 → DMA 仍在进行中而缓冲区可能被释放；`modules/driver/time.rs:329-331` CMOS 月份直接作数组下标 → RTC 寄存器异常即**内核 panic**；`modules/driver/time.rs:240-251` CMOS 读非原子（缺 `0x70|0x80` 握手）；`modules/driver/kbdout.rs:43-48` 在 IRQ 上下文取 `DECODER` 自旋锁 → 自锁死（同 `KBD_FRAME`、鼠标 `MOS_FRAME`）；`core/blkcache.rs:27` `Entry.vol` 是 `u8` 而卷号是 `usize`；`core/blkcache.rs:988` `dcount` 只减不增；`core/blkcache.rs` 整个 dirty/回写路径是死代码（从不置 dirty）。

**用户态运行时**：`impl_x86_64.rs:568-589` `sigprocmask` 把 32 位旧掩码**符号扩展** → 旧掩码写回时错位（bit 30 被清、32 个伪 bit 被置）；`impl_x86_64.rs:556-565` `sigaction` 失败返回 `-errno` 而非 `-1`，且 `sa_mask` 恒填全零；`impl_x86_64.rs:2490-2501` vs `posix.rs:354-365` **同一库里两套不兼容的 `termios`**（88 字节 u64 vs 60 字节 u32），导出的 `tcgetattr` 用的是错误那套；`impl_x86_64.rs:3379-3390` `execvp` 对空 PATH 分量生成 `/prog` 而非 `./prog` → 执行错程序；`impl_x86_64.rs:1610-1628` `getrlimit(NULL)` 空指针解引用；`prlimit64` **忽略 new_limit 并返回成功**；`impl_x86_64.rs:2096-2111` `pthread_create` 返回负 errno（POSIX 要正错误号）且 `pthread_t` 与 `pthread_self()` 不是同一命名空间；`impl_x86_64.rs:2102-2108` 线程数 ≥128 时 `tid % 128` **别名到主线程槽位** → 清掉主线程 TLS；`impl_x86_64.rs:1252-1255` `nanosleep` 丢弃 `rem` 出参；`impl_x86_64.rs:2880-2896` `pread/pwrite` 用 `lseek`+`read` 实现（非原子，且 `lseek` 失败被忽略 → **读到错误位置并报成功**）；`impl_x86_64.rs:2426-2452` `sbrk` 负增量按无符号处理 + 非线程安全；`lib.rs:401-432` `free` 不检测双重释放 → 空闲链表成环 → 两个活跃分配别名；`libdsm/src/lib.rs:118-141` `FramePoolHeader` 实际 **72 字节**（文档与 `CHAN_HEADER` 都是 64）→ 帧区与头部**重叠**；`fbconsole.rs:558-573` CSI 显式 0 参数被当成 1 → 光标多移一格；`fbconsole.rs:169-184` `fb_snapshot` 缓冲按上报几何分配但内核只认 80×24 → 不匹配时接管失败且**清屏**；`fbconsole.rs:344-364` 光标下划线可能写超阴影带；`font_sparse.rs:85-89` 页位图索引无边界检查；`impl_x86_64.rs:2832-2854` `realpath` 失败路径泄漏缓冲且先写后判；`impl_x86_64.rs:3437` `pthread_attr_setstacksize` **被忽略**（恒返回 0）；线程栈固定 64 KiB 且**无 guard page**；`libsystem/src/api.rs:366` `MAP_ANONYMOUS = 0o2000` 与内核/libc 的 `0x20` **不一致**；`impl_x86_64.rs:1725` `set_tid_address` 是假成功桩；`impl_x86_64.rs:1046` `getcwd` 失败不设 errno；`impl_x86_64.rs:1820-1839` `sysinfo`/`uname` 返回**编造的数值**。

**动态链接器**：`dynlinker/src/tls.rs:174-192` TLS module offset 的同步判据用 `index >= old_capacity` 而非"槽位为空" → DTV 槽位为空时**解析为偏移 0** → 拿到错误的 TLS 变量（静默内存损坏）；`dynlinker/src/relocation.rs:395-398` 所有重定位都要求 8 字节余量，4 字节形式（PC32/32/32S）会误拒合法镜像；`dynlinker/src/relocation.rs` 32 位溢出检查本身正确。

**fpm / 引导 / 构建**：`fpm-cli/src/main.rs:73` 给了 `--key-id` 但找不到 key 时**降级为不签名安装**（只打警告）；`fpm-core/src/lib.rs:262-266` 命令级 `permissions` 不校验是否为 bundle 级权限的子集 → **命令级提权**；`fpm-core/src/lifecycle.rs:96-100` 安装在 `commit` 之后失败 → 载荷留在盘上且**永远无法重装**（`AlreadyExists`），`gc` 也回收不了；`fpm-cli/src/main.rs:593-600` `trust rotate` **无需旧 root 授权**即可替换信任根，且 `verify_recovery_authorization` 是不可达的死代码；`fpm-core/src/registry.rs:63-69` `Registry::save` **无 fsync**（文档要求 tmp→fsync→rename→fsync_parent），且临时文件名固定 → 并发互相覆盖；`fpm-core/src/lifecycle.rs:269-285` `install_set` 失败时**不回滚**已装成员（与自身注释矛盾）；`fpm-core/src/audit.rs:65-77` 审计日志追加**非原子** → 并发下 `seq` 重复 → 哈希链**永久断裂**且无修复路径；`fpm-cli/src/main.rs:627-639` `refresh` **先写缓存再验签** → 伪造索引已落盘；`fpm-cli/src/main.rs:750` 版本比较用**字符串** → `1.10.0 < 1.9.0`；`fpm-cli/src/main.rs:698` `FORMA_OS_VERSION` 未设时 `current` 取自 desc 自身 → **重放/降级防护形同虚设**；`fpm-core/src/deps.rs:20` 同 id 不同版本的运行时实例被静默覆盖，冲突不入 plan；`fpm-core/src/lifecycle.rs:271-276` `.set` 容器**先全量读入内存**再检查 1 GiB 上限；`fpm-core/src/lifecycle.rs:169-175` `remove` 先注销后删文件且**吞掉删除错误** → 文件永久残留；`fpm-core/src/lifecycle.rs:53-56` 打包失败遗留临时 `.fap`；`userspace/system/devmgr/src/main.rs:474-478` DIAL 帧用 120 的下标切 64 字节数组 → **panic**；`userspace/system/devmgr/src/main.rs:536-557` `/dev` readdir 的 "null" 项追加**无边界检查** → panic；`userspace/system/sh/src/command.rs:486-492` `kill <非数字>` → `u32::MAX as i32 == -1` → 向**进程组 1（init）**发 SIGTERM（root 下直接杀死系统）；`userspace/system/sh/src/history.rs:84-88` 超长行 `copy_from_slice` **panic**；`userspace/system/sh/src/command.rs:633-645` `chmod` 八进制解析**溢出截断**；`userspace/system/init/src/main.rs:452-458` `fork()` 失败未处理 → **无限重启循环**；`userspace/system/diskutils/src/main.rs:25-39` `mount 0` 未拒绝根盘（而 `mkfs 0` 拒绝了）；`boot/forma-boot/src/main.rs:284-292` 内存映射条目超容量 → **静默死循环**（无诊断、无 reset）；`build.js:1026-1041` 生成的 `disk.img` **只检查存在性**就覆盖旧的（无尺寸/GPT/负载校验）；`build.js:906-911` ELF 后处理先读后校验 → 抛裸 `RangeError`；`boot/mk_redoxfs_disk.js:504` 非 512 倍数的 `FORMA_DISK_BYTES` → `BigInt()` 抛 `RangeError`。

</details>

---

## 4. LOW（69 条，摘要）

<details>
<summary>展开</summary>

- **内存**：`vmm_user.rs` `ensure_table` 拆 huge 时丢弃 `PTE_GLOBAL`；`blkcache.rs:650` 接受 `write_idx == cap`（多写一条记录）；`blkcache.rs:1118` 快照恢复同样不校验卷号；`vmm_access.rs` `translate` 不检查 `PTE_USER`（硬化项）。
- **调度**：`sched.rs` `rq_remove_all` 在 PROCS 临界区内遍历所有 CPU 队列（长关中断窗口，会触发 `watchdog_tick` 50 ms 阈值）；`sched.rs` `wake_thread` 的阻塞回退路径可在异常上下文取阻塞锁；`syscall.rs` `current_proc_slot` 的 `unwrap_or(0)` 静默落 idle 进程。
- **系统调用**：`sys_proc.rs` `SYS_PROC_INFO` priority 恒 0、name 边界 `.min(32)` 越界风险；`sys_signal.rs` `saved_blocked` 未屏蔽 SIGKILL/SIGSTOP；`sys_socket.rs` `recvfrom` 长度当指针；`abi/src/lib.rs` `IOQ_OP_V2_SIZE` 注释与实现不符（40 vs 32）；`syscall.rs` `SYS_FB_*` errno 宽度不一致。
- **文件系统**：`procfs.rs` inode 号全为 2；`vfs_path.rs` 允许 NUL 字节分量；`vfs_fd.rs` `dup` refcount 饱和；`redoxfs_fs.rs` `bump_fs_gen` 时机；`service_fs.rs` 重复 match 分支。
- **IPC/架构**：`ipc/port.rs` `port_stream_read` 零长度读返回 0（与 EOF 不可区分）；PTY slave 在 master 关闭时返回 EOF 而非 `EIO`；timerfd 未 arm 时 read 返回 0（应阻塞）；`ipc/pty.rs:515-533` `pty_slave_path` 槽位 ≥1e8 时**越界 panic**；`flight.rs` 多 CPU 数据竞争；`arch/idt_traps.rs` `exc_de` 缺 error code；TSS `iopb` 基址错误；IST 未初始化；`arch/ioapic.rs` 索引截断；`arch/percpu.rs` 别名 `&mut`；`arch/gdt.rs` `GDTS[cpu_id]` 无边界检查。
- **驱动**：`ahci` `flush_cache` 忽略状态；`ahci` 超时不 quiesce；`virtio_gpu` legacy virtqueue 布局；`virtio_gpu` 资源 id 伪造；`virtio_gpu` EDID 未对齐引用；`virtio_net`/`virtio_blk` notify BAR 映射可能短于通知偏移；`time.rs` CMOS 月份无校验、非原子读；`kbdout.rs` IRQ 上下文取自旋锁；`blkcache` `Entry.vol` 截断、`dcount` 失衡、dirty 路径为死代码。
- **用户态**：`realpath` 泄漏 + 先写后判；`strerror` 对所有 errno 返回同一句；`sbrk` 无符号化 + 非线程安全；`free` 无双重释放检测；`open` 读未初始化的 `rdx`；`set_tid_address` 假成功；`getcwd` 不设 errno；`sysinfo`/`uname` 编造数值；`font_sparse` 位图越界；`fbconsole` 下划线越界；`telldir` 声明但**全仓未实现**（链接期未定义符号）；`libsystem` 缺 `pthread_equal`。


</details>

---

## 5. 复核与更正记录

| 审计结论 | 复核结果 |
|---|---|
| "`fb_blit` 目标地址大 4 倍（`vga.rs:947`）" | **不成立**。`fb.pixels` 来自 `phys_win()`，是**字节地址**（`vmm.rs:27` 返回 `*mut u8`），`fb_blit` 的字节偏移正确。真正错的是 `put_pixel_at`（`vga.rs:148`）行项漏乘 4 —— 已作为 C-24 收录 |
| "`blkcache::write_at` 缓存命中不校验卷号" | **成立**，两个审计独立得出；与"多块 panic"是同一函数的不同缺陷（C-23 与 H-07） |
| "`virtio-blk` flush_cache 描述符泄漏" | **成立**（`driver.rs:543` 完成路径未归还链表） |
| "`copy_from_user`/`copy_to_user` 存在 `ptr+len` 溢出" | **不成立**。`syscall.rs:459` 的 `check_user_ptr` 用 `checked_add`，两个 copy 助手各自独立再校验长度；`dispatch()` 也有 `_ => ENOSYS` 兜底，syscall 号表无重复 |
| "`abi::IOQ_OP_V2_SIZE` 与内核布局不一致" | **不成立**（仅注释写 40B，实际 32B，`libioq::IoqOp` 与内核逐字节一致） |

### 构建验证

```
$ cargo +nightly check -Zjson-target-spec --target x86_64-unknown-none.json
error: could not compile `endian-num` (lib) due to 3128 previous errors
   --> .../endian-num-0.1.2/src/lib.rs:167
    = requires `meta_sized` lang_item

$ cargo +nightly check -Zjson-target-spec --target x86_64-unknown-none.json --no-default-features
error: could not compile `typenum` (lib) due to 112 previous errors
   --> .../typenum-1.20.1/src/lib.rs:...
    = requires `None` lang_item / cannot find trait `Copy`
```

- `endian-num 0.1.2` 与 `typenum 1.20.1` 都是 `redoxfs 0.9.1` 依赖树里的老 crate，在
  Rust 1.87+ 引入 `meta_sized` lang item 后**已无法编译**；`--no-default-features`
  （关掉 redoxfs）也照样被 `typenum` 挡住。
- `rust-toolchain.toml` 只写了 `channel = "nightly-x86_64-pc-windows-gnu"`，**没有钉日期**，
  因此任何新机器上都会解析到当时的最新 nightly。
- 结论：**AGENTS.md 规定的 `cargo check --target x86_64-unknown-none.json` 目前开箱即失败**，
  后续任何修复都无法通过项目自带的验证命令闭环。
- 好消息：两次失败**全部落在第三方 crate 内部，没有任何一条错误指向 `D:\formasrc` 自身的源码**
  （`grep "D:\\formasrc" 编译输出` 为空）——即 FormaOS 自有代码尚未暴露出编译期问题，
  但也因为依赖先挂而**没走到自己代码的检查阶段**。
- **修**：在 `rust-toolchain.toml` 里钉一个具体日期（例如 `channel = "nightly-2025-06-01"`），
  或升级 `redoxfs` / 替换 `endian-num`、`typenum` 为新版本。

---

## 6. 建议修复顺序

1. **内存破坏类**（C-01, C-04, C-05, C-23, C-24, C-26, C-29, C-30, H-63, H-64, H-66）—— 这些会破坏内存或直接停机。
2. **提权与信息泄露类**（C-15, C-16, C-17, C-18, C-19, C-20, C-21, H-07, H-46, H-74, H-76）—— 用户态可触发。
3. **死锁类**（C-02, C-03, C-06, C-07, C-11, C-12）—— 单机不可恢复。
4. **磁盘/文件系统损坏类**（C-02, C-35..C-40, H-39, H-40）—— 数据不可恢复。
5. **驱动与设备可用性**（C-25, C-27, C-28, H-63..H-69）。
6. **ABI 与用户态正确性**（H-72..H-76, C-18, M 系列）—— 影响所有用户程序。
7. **架构硬化**（C-06, C-13, C-14, H-19..H-26, H-51, H-52）—— 并发与竞态根治。
8. **工具链与构建**（H-77）—— 否则其余修复无法被验证。
</content>
