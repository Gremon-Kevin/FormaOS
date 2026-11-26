# 设计提案 0004：VFS 文件身份（inode / OpenFile / 挂载 / 页缓存）

状态：**DRAFT — 等待批准，不进入实现。**

2026-11-26 更新：数据卷 node id 已带卷标签（盘号编码），unlink 后
`fstat/read/write` 在 `/Volumes` 上同样成立；`readdir_typed` 直接带稳定
ino，getdents 不再逐项 lookup。`fork` 页表级 COW 与 swap 水线/后台回收
也已落地。仍开放：按 inode 的块回写、把 path+node-id 后端接口整体替换为
`FsNodeId`。
日期：2026-10-27。
前置：`architecture-review-2026-10-26.md`（E1–E7、根因 #5）、`0003`（已完成的基础设施）。
范围：内核 VFS 的对象模型与接口、挂载表、打开文件身份、页缓存与按需 mmap。
不包含：namespace/容器隔离、网络文件系统、驱动模型改造。

---

## 0. 一句话

把 VFS 从「**路径字符串 + node-id 逃生口**」改成「**挂载 → inode → 打开文件 → fd**」，
让 `unlink` 之后 fd 仍然有效、`cwd` 不再是一条会失效的路径、`mmap` 不再全量预读。

## 1. 依据（不重复问题描述）

| 文档条目 | 本文对应 |
|---|---|
| E1 无 mount(2)/挂载表，`FsBackend` 是封闭 enum | §4、§9 V3 |
| E2 FS 接口是 `read_at(path, off)` + `read_at_node_id` | §3 |
| E3 打开文件没有独立身份（`Fd.path` 即身份） | §2、§5、§9 V1 |
| E4 写后缓冲是给单个 FS 打的 VFS 补丁 | §6 |
| E6 `stat`/`dirent` 是假 POSIX（40 字节、伪造 `d_ino`） | §7、§9 V2 |
| E7 open flags 只有 8 位 | §8、§9 V2 |
| 根因 #5「路径即身份」 | 全文 |

现状（已核对，不是转述）：

- `kernel/src/vfs/fs_driver.rs:38` `pub enum FsBackend { Redox, Proc, Dev, Sys }`；
  `:51` `for_path()` 按前缀硬编码分派。
- `kernel/src/vfs/vfs_fd.rs:8` `struct Fd { flags: u8, offset: u64, backend, node_id: u64,
  path: [u8; MAX_PATH], pathlen }` —— **path 是身份，node_id 只是缓存**。
- `kernel/src/vfs/vfs.rs` `Stat { ino, size, is_dir, ctime, mtime, uid, gid, mode }`
  —— 无 `st_dev/st_nlink/st_blocks/st_blksize/st_rdev`，`ino` 目前由用户路径哈希填充。
- 文件 `MAP_PRIVATE` 在 `sys_mm` 里逐页 `read_at` 预读。

## 2. 目标 / 非目标

**目标**

1. `open` 之后**不再依赖路径**：`unlink`、`rename`、`rmdir` 不影响已打开的文件；
   `getcwd()` 在 cwd 被 unlink 后仍返回可用路径（或 `ENOENT`，二者 POSIX 都允许）。
2. 一个对象一种身份：`stat`、`getdents`、`mmap`、`fsync`、`chmod` 看到的是**同一个** inode。
3. 挂载点是一等对象：`mount(2)`/`umount(2)`，而不是编译期 enum + 前缀。
4. `mmap` 走页缓存、按需缺页；`msync` 按范围；`fsync` 按文件。
5. 每一步都可单独开机、单独回滚（吸取 0003 §11.2.1 的教训）。

**非目标（本提案明确不做）**

- namespace / 容器（PID/FS/NET/IPC 隔离）；`mount` 只在"全局挂载表"层面。
- 网络文件系统、FUSE 式用户态 FS 协议。
- 把 `/dev`、`/sys` 的同步 RPC 改成异步（E5 保持现状，单独提案）。
- 改动磁盘布局（RedoxFS/FAT32 的 on-disk 格式不动）。

## 3. 对象模型

```
Mount (superblock)        每个挂载实例：后端 + 根 inode + 只读标志 + 设备
  └─ Inode                稳定身份：(mount, fs_node_id)；引用计数；可被 unlink 后孤立存活
       ├─ Dentry（可选）    (parent_inode, name) → inode 的查找缓存，非身份
       └─ PageCache        按页缓存（V4 启用）
OpenFile（打开文件描述）  { inode, offset, flags, refcnt } —— dup 共享，open 新建
  └─ fd 表项               (pid, fd) → OpenFile
```

三条硬规则：

1. **身份只在 Inode**。`Dentry` 只是加速查找，删掉它不影响正确性。
2. **`dup` 共享 `OpenFile`**（共享 offset/flags/`O_APPEND` 状态）；`open` 新建。
3. **`unlink` 只删目录项**：inode 的 `links == 0` 且仍有 `OpenFile` 时进入孤立表，
   最后一个引用释放时才真正删除（POSIX unlink-open）。

## 4. 稳定 id 从哪来（本提案最关键的决策）

现在的 `node_id` 是 RedoxFS 的 `TreePtr`（物理块号）。**写文件会 CoW 出新树、指针会变**，
所以它不能直接当 inode 身份。三个选项：

| 选项 | 做法 | 代价 | 评价 |
|---|---|---|---|
| **A. FS 提供稳定 id** | RedoxFS 在节点里存一个单调 `file_id`（或加 inode 表）；FAT32/exFAT 用 `(目录簇, 目录项槽位, 生成号)` | 动 FS 的 on-disk/内存结构；RedoxFS 需要一次格式兼容方案 | **推荐目标态**：唯一能同时满足 unlink-open 与硬链接的方案 |
| B. 内核 pin 后端句柄 | `OpenFile` 持有 FS 的写句柄 + `(parent_dir, name)`，写回时刷新目录项 | 内核要知道"父目录+名字"，rename 后仍需追踪；硬链接无解 | 可作为 **V1 的过渡载体** |
| C. 保持路径身份 | 不改 | 现状 | 不满足目标 1 |

**建议：A 为目标、B 为迁移脚手架。** V0/V1 先在选项 B 上跑通语义（`OpenFile` 不依赖
路径解析、unlink 后仍可读写），同时给 RedoxFS 加稳定 `file_id`（V2 切换过去）。
这样每一步都能开机、都能回滚。

## 5. 生命周期与语义

| 事件 | 语义 |
|---|---|
| `open` | 解析路径 → `Inode` → 新建 `OpenFile`（`refs=1`）→ 分配 fd |
| `dup` / `dup2` | 共享同一 `OpenFile`，`refs += 1`（不新建 offset） |
| `fork` | fd 表复制，`OpenFile` 引用 +1（父子共享 offset，POSIX 语义） |
| `close` | `OpenFile` 引用 −1；归零且 inode `links == 0` → 删除 |
| `unlink` | 删目录项，`links −= 1`；`links == 0` 且无 `OpenFile` → 立即删除，否则进孤立表 |
| `rename` | 只改目录项；已打开的 inode 不受影响（这正是当前实现错误的地方） |
| `rmdir` | 要求 inode 是目录且为空；已打开仍可 `getdents` 到结束（POSIX 允许） |
| `cwd`/`root` | 持有 `Inode` 引用；被 unlink 后 `getcwd` 返回 `ENOENT` |
| 硬链接 | `link(2)` 增加 `links`；需要选项 A（稳定 id）才能正确实现 |
| 进程退出 | 关闭所有 fd（`OpenFile` 引用 −1），孤立 inode 随之释放 |

## 6. FS 后端接口（替换 E2 的 path+node_id）

后端只认句柄，**不再接受路径字符串**：

```rust
trait FileSystem {
    fn root(&self) -> FsNodeId;
    fn lookup(&self, dir: FsNodeId, name: &[u8]) -> Result<FsNodeId, Errno>;
    fn create(&self, dir: FsNodeId, name: &[u8], mode: u16) -> Result<FsNodeId, Errno>;
    fn mkdir(&self, dir: FsNodeId, name: &[u8], mode: u16) -> Result<FsNodeId, Errno>;
    fn read(&self, ino: FsNodeId, off: u64, buf: &mut [u8]) -> Result<usize, Errno>;
    fn write(&self, ino: FsNodeId, off: u64, buf: &[u8]) -> Result<usize, Errno>;
    fn truncate(&self, ino: FsNodeId, len: u64) -> Result<(), Errno>;
    fn readdir(&self, ino: FsNodeId, cursor: u64, out: &mut DirBuf) -> Result<(), Errno>;
    fn stat(&self, ino: FsNodeId) -> Result<Stat, Errno>;
    fn set_mode(&self, ino: FsNodeId, mode: u16) -> Result<(), Errno>;
    fn set_owner(&self, ino: FsNodeId, uid: u32, gid: u32) -> Result<(), Errno>;
    fn set_times(&self, ino: FsNodeId, a: (u64,u32), m: (u64,u32)) -> Result<(), Errno>;
    fn unlink(&self, dir: FsNodeId, name: &[u8]) -> Result<(), Errno>;
    fn rename(&self, d1: FsNodeId, n1: &[u8], d2: FsNodeId, n2: &[u8]) -> Result<(), Errno>;
    fn sync(&self, ino: FsNodeId) -> Result<(), Errno>;
}
```

`/dev`、`/sys`、`/proc` 是**伪挂载**：各自实现同一 trait，内部仍是现有 RPC（E5 不动）。

路径解析成为 VFS 内部循环：`mount → root inode → lookup 每段 → 跨挂载点切换 mount`。

## 7. stat / dirent 的 POSIX 化

- `Stat` 增加 `dev/nlink/blocks/blksize/rdev`，并让 `ino` **来自 inode**（不再路径哈希）。
- 新增 `SYS_STATX`（Forma 号段）返回扩展字段；旧的 40 字节 `SYS_STAT_META` 保留
  兼容（迁移期由 libc 决定用哪个）。
- `getdents` 目录游标改成 **per-OpenFile 的 `(index, cookie)`**；`d_ino` 用 inode 的
  稳定 id，跨多次 `readdir` 一致（现在是路径哈希，rename 后会变）。

## 8. open flags

`Fd.flags` 从 `u8` 扩到 `u32`，语义搬到 `OpenFile.flags`：

- 支持 `O_DIRECTORY`（不是目录 → `ENOTDIR`）、`O_NOFOLLOW`（末段是符号链接 → `ELOOP`）、
  `O_PATH`（只用于 `fstat`/`fchdir`/`*at` 的目录 fd）、`O_TMPFILE`（V5 可选）。
- `O_CLOEXEC`/`O_NONBLOCK` 从 `CapEntry.rights` 移到 `OpenFile.flags`（与 POSIX 一致；
  现在它们和"能力位"混在一个字段里，`cap_restrict` 会误伤）。

## 9. 分阶段（每阶段必须能开机 + 可回滚）

| 阶段 | 内容 | 验收 |
|---|---|---|
| **V0** 身份脚手架 | 引入 `Inode`/`OpenFile` 类型，`fd` 指向 `OpenFile`；内部仍用现有 `node_id`/path 调用后端。**行为不变** | 全量回归绿（`enosys`/`shmopenprobe`/`ptystress`/`stdthread`） |
| **V1** unlink-open + cwd | `unlink` 不再卸载 fd；`cwd` 持有 inode；`rename` 不影响已打开文件 | 新用例 `unlinkopen`：打开→unlink→读写→close；`sh`/`find` 不回归 |
| **V2** 稳定 id + stat/dents | RedoxFS 加稳定 `file_id`；`stat` 扩展字段；`getdents` 游标与稳定 `d_ino`；`Fd.flags` 扩 32 位 + `O_*` | `statprobe`（字段/ino 一致）、`readdir` 多次一致、`O_DIRECTORY` 语义 |
| **V3** 挂载表 | `SYS_MOUNT`/`SYS_UMOUNT`；`FsBackend` → 挂载实例注册表；`/Volumes/*` 真实挂载 | `volumes` 用例：挂载第二块盘、跨挂载点路径解析、只读拒绝写 |
| **V4** 页缓存 + demand mmap | per-inode 页缓存；`mmap` 只登记 VMA、缺页时读；`msync` 按范围；`fsync` 落盘 | 64MB 文件 `mmap` 峰值内存 < 8MB；写入后 `msync` 范围生效 |
| **V5**（可选） | `O_TMPFILE`、`/dev`/`/sys` RPC 异步化 | 单独提案 |

## 10. 并发与锁序

- 每 `Mount` 一把读写锁（后端串行化）；每 `Inode` 一把锁保护 `links/孤立标志/页缓存`；
  dentry 缓存用分片锁。
- VFS 全局锁只保护"挂载表 + fd 表分配"，**绝不**跨后端 IO 持有（当前
  `PROCS` 锁贯穿用户拷贝的问题不能在新路径复现）。
- 锁序：`PROCS(2) → Mount → Inode → PageCache`；禁止反向。

## 11. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| RedoxFS 的 CoW 让 node_id 不稳定 | 身份方案 A 需要改 FS | 先用 B（V1）跑通语义，A 在 V2 单独验证；FS 改动带迁移测试 |
| 一次性改动面过大 | 回归难定位 | 严格按 V0–V4 分阶段，每阶段单独构建 + 单独跑用例（0003 §11.2.1 的教训） |
| 页缓存与 COW/shared 语义冲突 | 数据损坏 | V4 前先做 `MAP_PRIVATE` 与 `MAP_SHARED` 的矩阵测试 |
| 孤立 inode 泄漏 | 磁盘空间不回收 | 孤立表 + 每挂载统计 + 启动自检；`df` 暴露 |

## 12. 需批准的决策

1. 身份用 **A（FS 稳定 id）为目标、B（open 句柄 pin）为迁移载体**？
2. 分五个阶段 V0–V4（每阶段可开机）、V5 另议？
3. `stat` 扩展走 **新增 `SYS_STATX`**、旧接口保留，而不是改 40 字节线上格式？
4. `O_CLOEXEC/O_NONBLOCK` 从 `CapEntry.rights` 移到 `OpenFile.flags`（`cap_restrict` 不再误伤）？
5. 本批**不做** namespace，挂载表全局唯一？
