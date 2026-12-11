# FPM 已知问题与上游观察

本文件记录 FPM 开发中发现、但**归属 FormaOS 内核/用户态 std**、因约束（不改 OS 仓库）只在 fpm 侧
绕过或暂不处理的现象。每条给出：现象、最小复现、fpm 侧处置、建议的 OS 侧排查方向。

---

## KI-1：FormaOS 上 `std::fs::create_dir_all` 对多级嵌套路径失败

**状态**：fpm 侧已绕过（`fpm_core::ensure_dir`）；OS 侧未处理。

**现象**：在 FormaOS 设备内，`std::fs::create_dir_all` 创建**多级**嵌套目录（父目录尚不存在）返回
`FormaOS error (os error 2)`（ENOENT）；而**逐级**用 `std::fs::create_dir` 创建同样的目录树成功。

**首次发现**：设备内运行 `fpm-selftest` 时 `fs/roundtrip` 检查 FAIL（os error 2）；同一自检在宿主
`cargo test` 下全绿。受影响的操作包括：安装暂存目录 `Apps/.staged/<txn>/payload`、信任目录
`Config/fpm/trust`、审计目录、`ExecutionPlan` 的 `Config/*` 写入等——凡是"在尚不存在的多级目录下写文件"
都会 ENOENT。

**最小复现**（在 FormaOS 内运行）：

```rust
// A. 失败
std::fs::create_dir_all("/State/temp/probe/a/b/c")
    .unwrap();                       // -> Err(FormaOS error (os error 2))

// B. 等价但成功：逐级创建
std::fs::create_dir("/State/temp/probe").unwrap();  // 父 /State/temp 已存在
std::fs::create_dir("/State/temp/probe/a").unwrap();
std::fs::create_dir("/State/temp/probe/a/b").unwrap();
std::fs::create_dir("/State/temp/probe/a/b/c").unwrap();
```

（`/State/temp` 已存在；`std::fs::create_dir_all(root)` 只差一级时也能成功，故不是"mkdir 完全不可用"。）

**推断**：底层 `mkdir` 系统调用本身可用（B 成功）。差异在 `create_dir_all`：当**父目录不存在**时，
它依赖 `mkdir` 返回 `ErrorKind::NotFound` 才会向上递归创建父目录；若 FormaOS 的 mkdir/路径解析在
"父目录缺失"时返回了**非 `NotFound`** 的 errno（或错误的 ErrorKind 映射），`create_dir_all` 就会直接
把该错误返回，而不是逐级回溯。换言之：**可能是 FormaOS 用户态 std 对 mkdir "parent missing" 的
errno → ErrorKind 映射不正确**（ENOENT 未映射为 `NotFound`），而非 mkdir 本身有缺陷。

**fpm 侧处置**：`fpm-core` 增加 `ensure_dir(path)`——按 `std::path::Component` 逐级 `create_dir`，忽略
`AlreadyExists`，不使用 `create_dir_all`；`fpm-core` 内所有目录创建改走 `ensure_dir`（`lifecycle`、
`registry`、`transaction`、`audit`、`trust`、`plan`、`archive::extract_archive` 等）。
设备内 `fpm-selftest` 的 `fs/roundtrip` 用 `ensure_dir` 后 PASS。

**建议 OS 侧排查**：检查 `userspace/libs/libc`（或 std 的 `sys/forma` fs 后端）中 `mkdir`/`open` 在
"父目录不存在"时返回的 errno，以及该 errno 到 `std::io::ErrorKind` 的映射是否为 `NotFound`；对照
`std::fs::create_dir_all` 的递归前提（需要 `NotFound`）。若确实不是 `NotFound`，修正映射即可让
`create_dir_all` 恢复。

**验证命令**：`fpm-selftest`（设备内）；`cargo test -p fpm-core selfcheck`（宿主）。

---

## KI-2：内核 `rename` 调试打印刷屏（噪音，非错误）

**状态**：不处理（仅影响日志可读性）。

**现象**：设备内频繁 `rename` 时，串口出现大量 `[D] rename pid=0x...` 行，淹没程序输出。

**备注**：属内核调试输出，FPM 功能不受影响。记录以便日后在 OS 侧决定是否降级/加开关。

---

## KI-3：设备端测试输入受限（USB HID 输入预算）

**状态**：测试方法规避（一次启动只发一条短命令）。

**现象**：`boot/testlib` 经 USB HID 注入按键，约 20+ 次按键后失效（日志伴随 `[XHCI] xfer timeout`），
且单行回显在约第 13 字符处中断。因而不便通过交互 shell 在设备内跑长命令序列。

**处置**：把"完整验证"做成独立用户态程序 `fpm-selftest`，设备内只需下发 `fpm-selftest` 一条短命令，
输出经串口回读。若要跑更长的设备内交互脚本，需要给串口加输入通道（属 OS 仓库，未做）。

---

## KI-4：设备内 `fpm-selftest` 结果非确定性（偶发失败/挂起）

**状态**：未处理（疑似 FormaOS 侧非确定性；fpm 侧无法根治）。

**现象**：同一镜像、同一命令，多次运行 `fpm-selftest` 结果不一致：
- 一次 `22 passed, 0 failed`（全绿）；
- 一次 `21 passed, 1 failed`，失败项 `archive/verify-signed: file checksum mismatch`；
- 一次运行中途无任何 PASS 输出、疑似挂起（长时间未回到 shell）。

而**宿主** `cargo test`（45 + 2）与库级 `selfcheck` 测试**始终确定性通过**，同样的代码与同样的
内存字节在宿主不会失败。

**影响**：设备端验证结果时而全绿、时而失败，无法作为稳定判据；`archive/verify-signed` 用**内存字节**
（`tar::Builder` 生成、`tar::Archive<Cursor>` 读回）自校验即"file checksum mismatch"，说明**同一进程内**
构造出的字节在读回时可能与写入内容不一致。

**推断**：FormaOS 侧非确定性——可能是 std/内核在 fs 读取、内存分配/初始化，或 tar 解析路径上的
未定义行为（宿主同代码确定性通过，故非 fpm 的业务逻辑）。也可能与 KI-1（目录创建）同源，属
用户态 std 在 `restricted_std` 下的实现细节。

**建议 OS 侧排查**：
1. 用**固定输入**在设备内重复运行同一段"构造 tar → 立即读回校验"的最小程序，观察是否偶发不匹配；
2. 检查 `userspace/libs/libc`/std 的 `read`/`mmap`/`Vec` 扩容路径是否存在未初始化读；
3. 与 KI-1 的 mkdir 路径一起排查用户态 std 的 fs 后端。

**附带**：设备内偶见 `/tmp/fpm-pack-*.fap`、`/tmp/fpm-delta-base-*.fap` 等裸路径行（无 `[D]` 前缀）
与大量 `[D] rename` 行——均为**内核调试输出**（见 KI-2），非 fpm 打印。

### 2026-10-17 目标探测进展

- 新增独立复现程序 **`fpm-ki4`**（`packages/fpm/cli/src/bin/fpm_ki4.rs`，随镜像到 `/Apps/system/tests/fpm-ki4`）：
  在设备内"构造 tar package → 立即读回校验"循环 N 次，打印首个/全部不一致。
- **设备内 `fpm-ki4 500` → 0 不一致；`fpm-ki4 5000` → 0 不一致。** 即**纯内存 tar 往返在设备上稳定**。
- 但**完整 `fpm-selftest` 仍偶发**：同镜像两次运行 → 第 1 次 `22/1`、第 2 次 `23/0`。
- 结论修正：KI-4 的偶发**不在孤立的"构造→读回"路径**，而出现在**全量负载下**（大量 install/remove、
  fs 写、内存分配交织）。下一次定位方向：在 `fpm-selftest` 内让失败项**原地重跑单次并打印**，
  或在全量负载中定位是哪个前置操作诱发了后续不匹配（疑似 fs/内存副作用，而非 tar 本身）。
- 目标测试策略（已定）：`fpm-selftest` 采用**重试到通过/连错 N 次**的记录式判定。

### 2026-10-18 结论：与"复用被写回的 disk.img"强相关

- 观察：**连续多次**在同一 `disk.img` 上启动 QEMU 运行 `fpm-selftest` 时，出现偶发失败/挂起；
  而**每次运行前复制一份全新的 `disk.img`** 后，**连续 3 次均为 `24 passed, 0 failed`**。
- 单独复现程序 `fpm-ki4 5000` → 0 不一致（纯内存往返稳定）。
- 自检内置诊断（`ki4/diagnose`，300 次）在一次失败中报：
  `seed 59: file checksum mismatch (immediate rerun reproducible 0/5)` —— **同一输入立即重跑 0/5 复现**，
  说明失败**不是输入决定**，而是**进程/磁盘累计状态相关**。

**当前处置（fpm 侧）**：
- 目标测试**一律在每次运行前复制 `disk.img` 到临时文件**再启动 QEMU（本次测试脚本已如此），
  避免跨运行在 RedoxFS 上累积状态污染结果。按此做法目标验证确定性通过。
- 仍在 OS 侧存疑：同一镜像文件被多次写回后会导致后续启动的文件系统/内存状态异常
  （可能与 RedoxFS rename/删除的残留、或用户态 std 的内存路径同源）。建议 OS 侧用
  "同一镜像文件反复启动并写文件"的最小用例复现。

---

## KI-5：远程源 / 网络——按决定推迟

**状态**：不实现（用户决定"先不做网络"）。

**背景**：FPM 设计里远程源要求 **HTTPS**。本工作区内**未找到传输层 TLS 能力**——全仓唯一名为 `tls*` 的是
`userspace/tests/tlsprobe`（`libtlsprobe.so`），那是**线程局部存储**探针，与 TLS(TLS/HTTPS) 无关；
`Cargo.lock`/依赖里也没有 rustls / native-tls / webpki / ring 等传输 TLS 组件。

**处置**：
- `fpm` **不自行实现** HTTP/TLS（曾短暂加过一个手搓 `http.rs` 客户端，已按决定移除）。
- `load_source_indexes` 只处理 `type = local`；`type = remote` 条目被跳过，远程安装/`refresh` 均未实现。
- 待系统提供明确的 TLS/HTTPS 接口（共享库或 helper crate）后，再把远程源接到那一层，而不是 fpm 自管 TLS。

**待办前置**：确认系统 TLS 接口形态（接口名/路径/导出）与网卡开启方式（用户称"网卡只需加一个配置"）。
