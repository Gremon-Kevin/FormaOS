# 文件系统解耦设计（RedoxFS ↔ VFS）

状态：已落盘（2026-09-16 磁盘恢复后补写）
目标：内核不硬绑 RedoxFS，可整体更换/新增文件系统实现。

## 1. 分层契约

```
syscall.rs (POSIX 语义: fd 表、路径解析、权限)
    ↓
vfs.rs
    ↓
fs_driver.rs  ← FsBackend 固有门面（Errno 签名，POSIX 边界）+ with_fs 静态路由
    ├─ FsBackend::Redox → persistent root (RedoxFS)
    ├─ FsBackend::Proc  → synthetic /State/proc (+ /proc 别名)
    ├─ FsBackend::Dev   → ServiceFs::DEV → 转发 devmgr（共享通道 devmgr-io）
    └─ FsBackend::Sys   → ServiceFs::SYS → 转发 sysmgr（共享通道 sysmgr-io）
        ↓
kernel/src/vfs/filesystem.rs ← FileSystem trait（唯一 FS 契约）
        ↓
kernel/src/fs/*         ← 具体实现（redoxfs_fs / procfs / …）
```

- `FileSystem` trait（`kernel/src/vfs/filesystem.rs`）：`exists/lookup/read_at/write_at/
  append/truncate/create/unlink/mkdir/rmdir/rename/chmod/symlink/readlink/mkfifo/hardlink/
  readdir/readdir_typed/readonly/resize`，另含 node-id 直读直写接口
  （`read_at_node_id/write_at_node_id/resolve_node_id/stat_node_id/open_node`，
  供 mmap 文件映射/共享帧写回与 unlink 后 fstat 使用；不支持的 FS 默认
  EINVAL/0）。数据卷 id 编码盘号（bit63 标签 + bit62..32 盘号 + 低 32 位
  卷内 node），根卷仍是裸 id。`readdir_typed` wire 为
  `[dtype:1][ino:u64 LE][name]\n`（FAT/服务目录 ino=0，VFS 回退路径哈希）。
- `FsBackend`（`kernel/src/vfs/fs_driver.rs`）：静态多路复用器。固有方法
  （Errno 签名）是调用方的唯一调用面，内部 `impl FileSystem for FsBackend`
  逐方法经 `with_fs` 路由到具体 FS；换 FS 只改 `with_fs` 分支。
- `ServiceFs`（同文件）：`/dev`、`/sys` 的一等 FileSystem 实现，RPC 转发到
  devmgr/sysmgr（`service_fs.rs`，OP_OPEN/EXISTS/STAT/READ/READDIR/IS_DIR）。
  只读（可变操作 → EROFS），readdir/readdir_typed 输出 dtype=8 + ino=0 前缀格式。
- `FsBackend::for_path()` 只调用 `vfs::mount::resolve()`：挂载表是唯一 owner
  （内置基线 + 运行期 `mount(2)` 动态项，最长前缀优先），不再有前缀 if/else 链。
  内核 FS 实现（RedoxFS/FAT32/exFAT/ProcFS）与用户态 `ServiceFs`（`/dev` `/sys`）
  走同一条注册路径；按 D1/§2.4，根盘/卷 FS 留内核（同 macOS kext / Windows fastfat）。

## 2. 与 RedoxFS 的全部耦合点（7 处）

| # | 位置 | 耦合内容 | 解耦处理 |
|---|------|---------|---------|
| 1 | `src/main.rs` `ahci_boot_worker()` | `match redoxfs_fs::mount()` **未包 cfg** | 包 `#[cfg(feature="redoxfs")]`（已修） |
| 2 | `kernel/src/vfs/fs_driver.rs` `with_fs()` | `FsBackend::Redox => f(&redoxfs_fs::RedoxFs)` **未包 cfg** | cfg 门控 + 关闭时回退 ProcFs（已修） |
| 3 | `kernel/src/fs/redoxfs_fs.rs` node-id 三方法 | 调用本模块 `read_at_by_node_id` 等 | 模块文件头 `#![cfg(feature="redoxfs")]` 自门控；关闭时 FsBackend 走 FileSystem trait 默认 EINVAL/0 |
| 4 | `kernel/src/vfs/fs_driver.rs` `use crate::redoxfs_fs;` | 无条件 use | cfg 门控（已修） |
| 5 | `src/main.rs` 模块声明 | `mod redoxfs_disk;` `mod redoxfs_fs;`（`#![cfg]` 在模块文件内，保留即可） | 无需改：模块文件自带 `#![cfg(feature="redoxfs")]`，关 feature 时为空模块 |
| 6 | `Cargo.toml` | `default = ["redoxfs"]`、`redoxfs = { path = "third_party/redoxfs" }` | 保留：feature 开关即解耦开关 |
| 7 | `procfs.rs` | 无 redoxfs 依赖 | 无 |
| 8 | `kernel/src/platform/ahci.rs` | `#![cfg(feature="redoxfs")]` 把通用 SATA 驱动绑死在 redoxfs 上 | 已移除：AHCI 是根盘通用块设备驱动，换 FS 仍需读盘（已修） |
| 9 | `kernel/src/arch/idt_entry.rs` | 无条件 `crate::ahci::handle_interrupt()` | 随 ahci 模块解绑后自然可用（已修） |

关闭 feature 的构建验证：`cargo check --target x86_64-unknown-none.json --no-default-features`
（预期通过；Redox 后端回退为 Proc 合成只读后端）。

## 3. 更换文件系统（如原生 FS）的标准步骤

1. 在 `kernel/src/fs/` 新建 `myfs_fs.rs`，`impl FileSystem for MyFs`
   （实现 `lookup/read_at/write_at/…`；node-id 接口按需实现）。
2. 在 `src/main.rs` 注册模块：`#[path = "modules/filesystem/myfs_fs.rs"] mod myfs_fs;`
   （内部 `#![cfg(feature="myfs")]` + Cargo feature 开关）。
3. 在 `fs_driver.rs` 的 `with_fs()` 增加路由分支：
   `FsBackend::Redox => f(&myfs_fs::MyFs),`（并处理 cfg 组合）。
4. 实现 `FormaDisk` 等价物（磁盘读写适配，参考 `redoxfs_disk.rs`）。
5. 挂载逻辑：替换 `main.rs` 中 `redoxfs_fs::mount()` 为 `myfs_fs::mount()`。
6. 用 `--no-default-features` 验证 RedoxFS 可整体摘除。

## 4. 决策基线

- 保持 `no_std`；**允许且必须有动态分配**：VFS 路由层（`FsBackend` 枚举 + trait
  分派）本身不分配，但具体 FS 实现可以使用内核全局堆。RedoxFS 的 htree 目录项
  分裂（`add_dir_entry`）就用 `Vec<(HTreeHash, DirEntry)>` 排序——是否依赖堆
  完全由目标 FS 决定，不能用"无堆"约束 FS 实现。
  因此内核堆是 FS 的硬依赖：必须支持 SST/多核（`LockedHeap` + cli spinlock）、
  页后备扩展（PMM 帧），并对 double-free / 扩展块头损坏做防御（见
  `kernel/src/mm/heap.rs`）。
- 用户态程序只走 POSIX 层（`/dev`、`/sys` 仅存在于 POSIX 兼容层，转发 devmgr/sysmgr）。
- 第三方源码（redoxfs、rust-src、libc）一律不改：解耦靠自研适配层完成。
- node-id 抽象保持 FS 无关，避免 mmap/共享帧写回直接依赖具体 FS。

## 5. 写后缓冲（write-behind，`vfs_wbuf.rs`）

RedoxFS 的**每一笔** `write_at` 都是完整事务（htree 走查 + 提交屏障），所以
"用户态按 4 KiB 写 1 MiB（256 次系统调用）"会变成 256 次事务。`kernel/src/vfs/vfs_wbuf.rs`
在 VFS 层把同一 vfd 的连续写聚合成 64 KiB 才下发一次：

- 缓冲表是 `static WBUF: SpinLock<BTreeMap<usize, Wbuf>>`，键是 vfd（dup/fork 共享同一
  vfd → 共享同一缓冲，与 open-file description 语义一致）。条目里同时记 backend 与
  绝对路径，fd 关闭后 vfd 号被复用时仍按**原路径**下发。
- 只对 `FsBackend::Redox`、非 `O_APPEND`、非数据卷（`volumes::route` 为 None）
  的单笔 < 64 KiB 的写生效；其余全部走原来的直写路径。数据卷仍按路径直写
  （node id 已带卷标签，但 wbuf 的下盘目标选择保持保守）。缓冲分配失败
  （`try_reserve`）时调用方退回直写，不丢数据。
- **一致性铁律**：任何"要看内容/大小"的动作之前必须先落下缓冲——`read`（按路径，含
  其它 fd 的未下发数据）、`lseek(SEEK_END)`/`fstat`/`ftruncate`/`fsync`（本 fd）、
  `open`/`stat`/`unlink`/`rename`（按路径，在名字变化之前）、`msync`（全量）、进程退出
  （`free_fds` → `cap_close` → `close`）。落下是一次写事务 → 节点 id 换了，`read` 会
  重取快照，防陈旧块号（撕裂读防线）。
- 实测（`userspace/tests/bench`，QEMU TCG）：1 MiB 按 4 KiB 写 **1645 ms → 141 ms**，
  与单笔 1 MiB 写（144 ms）持平——两者现在都是 16 次事务。

## 快照式 A/B（块层）

不改 GPT 分区布局，用 `blkcache` 的写日志快照做“回滚式 A/B”：

- 超级块尾部（偏移 1024）持久化 `boot_active / boot_prev / boot_pending /
  boot_tries`；旧内核忽略这些字节。
- `SYS_BOOT_UPDATE_BEGIN`：flush 后给当前良好状态打快照，记为 `prev`。
- 更新写入完成后 `SYS_BOOT_UPDATE_COMMIT`：给新状态打快照，置
  `active = pending = new_id`、`tries = 0`。
- 启动自检（init/登录链路）通过后 `SYS_BOOT_CONFIRM` 清 pending。
- `redoxfs_fs::mount` 打开 FS 前调用 `blkcache::boot_preflight()`；pending
  槽连续两次启动仍未确认时，`snap_restore(prev)` 回滚并清 pending。
- `SYS_BOOT_STATUS` 返回 32 字节 `(active, prev, pending, tries)`。
- 局限：回滚式快照会丢弃 `prev` 之后的写入；`SYS_BOOT_STATUS` 可查询
  `(active, prev, pending, tries)`。

### 同时可见的只读快照视图

- `SYS_SNAP_VIEW_OPEN(id)`：block 层为快照 id 建只读视图，并打开独立的
  `RedoxFileSystem<FormaDisk>` 只读实例；当前根 FS 继续正常读写。
- 路径视图：`/State/snapshots/<id>/...` 可直接 `ls/cat`；`/State/snapshots`
  列出已注册快照 id。写入返回 `EROFS`。
- 视图数据来源：打开时扫描快照日志一次，收集 `snap_id == id` 的旧块；
  之后当前系统写这些块时，CoW 路径把旧内容同步进视图。
- `SYS_SNAP_VIEW_READ(id, path, offset, buf, len)`：从指定视图读文件
  （root-only）。
- `SYS_SNAP_VIEW_CLOSE(id)`：关闭视图；id=0 关闭全部。视图打开期间该
  快照不会被日志回收（`SYS_SNAP_DELETE` 拒绝）。
- 最多 4 个快照视图并行，连同当前根 FS 可同时可见 5 个时点。

