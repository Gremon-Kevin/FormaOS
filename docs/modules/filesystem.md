# 文件系统解耦设计（RedoxFS ↔ VFS）

状态：已落盘（2026-09-16 磁盘恢复后补写）
目标：内核不硬绑 RedoxFS，可整体更换/新增文件系统实现。

## 1. 分层契约

```
syscall.rs (POSIX 语义: fd 表、路径解析、权限)
    ↓
vfs.rs
    ↓
fs_driver.rs  ← FsDriver trait + FsBackend 静态路由（no_std、无堆、无 vtable）
    ├─ FsBackend::Redox → persistent root (RedoxFS)
    ├─ FsBackend::Proc  → synthetic /State/proc (+ /proc 别名)
    ├─ FsBackend::Dev   → 转发 devmgr（共享通道 devmgr-io）
    └─ FsBackend::Sys   → 转发 sysmgr（共享通道 sysmgr-io）
        ↓
subsystem/vfs/filesystem.rs ← FileSystem trait（FS 无关契约）
        ↓
modules/filesystem/*         ← 具体实现（redoxfs_fs / procfs / …）
```

- `FileSystem` trait（`src/subsystem/vfs/filesystem.rs`）：`exists/lookup/read_at/write_at/
  append/truncate/create/unlink/mkdir/rmdir/rename/chmod/symlink/readlink/mkfifo/hardlink/
  readdir/readdir_typed/readonly`，附带 `FsError`（12 种错误码，映射 vfs::Errno）与
  `readdir_typed` 默认实现。
- `FsDriver` trait（`src/subsystem/vfs/fs_driver.rs`）：FS 无关的操作面，另含
  node-id 直读直写接口（`read_at_node_id/write_at_node_id/resolve_node_id`，供 mmap
  文件映射/共享帧写回使用；不支持的 FS 默认 EINVAL/0）。
- `FsBackend::for_path()` 前缀路由：`/State/proc`→Proc，`/dev`→Dev，`/sys`→Sys，其余→Redox。
- `/dev`、`/sys` 不再经过任何磁盘 FS：Dev/Sys 后端直接 RPC 转发到 devmgr/sysmgr
  （`service_fs.rs`，OP_OPEN/EXISTS/STAT/READ/READDIR/IS_DIR）。

## 2. 与 RedoxFS 的全部耦合点（7 处）

| # | 位置 | 耦合内容 | 解耦处理 |
|---|------|---------|---------|
| 1 | `src/main.rs` `ahci_boot_worker()` | `match redoxfs_fs::mount()` **未包 cfg** | 包 `#[cfg(feature="redoxfs")]`（已修） |
| 2 | `src/subsystem/vfs/fs_driver.rs` `with_fs()` | `FsBackend::Redox => f(&redoxfs_fs::RedoxFs)` **未包 cfg** | cfg 门控 + 关闭时回退 ProcFs（已修） |
| 3 | `src/subsystem/vfs/fs_driver.rs` node-id 三方法 | 直调 `redoxfs_fs::read_at_by_node_id` 等 | cfg 门控，关闭时返回 EINVAL/0（已修） |
| 4 | `src/subsystem/vfs/fs_driver.rs` `use crate::redoxfs_fs;` | 无条件 use | cfg 门控（已修） |
| 5 | `src/main.rs` 模块声明 | `mod redoxfs_disk;` `mod redoxfs_fs;`（`#![cfg]` 在模块文件内，保留即可） | 无需改：模块文件自带 `#![cfg(feature="redoxfs")]`，关 feature 时为空模块 |
| 6 | `Cargo.toml` | `default = ["redoxfs"]`、`redoxfs = { path = "redoxfs-0.9.1-fixed" }` | 保留：feature 开关即解耦开关 |
| 7 | `procfs.rs` | 无 redoxfs 依赖 | 无 |
| 8 | `src/modules/driver/ahci.rs` | `#![cfg(feature="redoxfs")]` 把通用 SATA 驱动绑死在 redoxfs 上 | 已移除：AHCI 是根盘通用块设备驱动，换 FS 仍需读盘（已修） |
| 9 | `src/core/arch/idt_entry.rs` | 无条件 `crate::ahci::handle_interrupt()` | 随 ahci 模块解绑后自然可用（已修） |

关闭 feature 的构建验证：`cargo check --target x86_64-unknown-none.json --no-default-features`
（预期通过；Redox 后端回退为 Proc 合成只读后端）。

## 3. 更换文件系统（如原生 FS）的标准步骤

1. 在 `src/modules/filesystem/` 新建 `myfs_fs.rs`，`impl FileSystem for MyFs`
   （实现 `lookup/read_at/write_at/…`；node-id 接口按需实现）。
2. 在 `src/main.rs` 注册模块：`#[path = "modules/filesystem/myfs_fs.rs"] mod myfs_fs;`
   （内部 `#![cfg(feature="myfs")]` + Cargo feature 开关）。
3. 在 `fs_driver.rs` 的 `with_fs()` 增加路由分支：
   `FsBackend::Redox => f(&myfs_fs::MyFs),`（并处理 cfg 组合）。
4. 实现 `FormaDisk` 等价物（磁盘读写适配，参考 `redoxfs_disk.rs`）。
5. 挂载逻辑：替换 `main.rs` 中 `redoxfs_fs::mount()` 为 `myfs_fs::mount()`。
6. 用 `--no-default-features` 验证 RedoxFS 可整体摘除。

## 4. 决策基线

- 保持 no_std / 无堆 / 无动态分派：静态 `FsBackend` 枚举 + trait 方法分派，换 FS 只换实现。
- 用户态程序只走 POSIX 层（`/dev`、`/sys` 仅存在于 POSIX 兼容层，转发 devmgr/sysmgr）。
- 第三方源码（redoxfs、rust-src、libc）一律不改：解耦靠自研适配层完成。
- node-id 抽象保持 FS 无关，避免 mmap/共享帧写回直接依赖具体 FS。
