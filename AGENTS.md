# FormaOS AI Entry

## Read Budget

1. Read this file first.
2. Read exactly one relevant `docs/modules/*.md`, then only its direct source files.
3. Never read `target/`, `userspace/target/`, `disk.img`, generated images, logs, or `docs/history/CHANGELOG.md` by default.

## Task Routing

| Scope | Read first |
|---|---|
| Boot, traps, GDT, APIC, SMP | source: `kernel/src/arch/`, `kernel/src/boot/` |
| PMM, VMM, COW, mappings | source: `kernel/src/mm/` |
| Processes, scheduler, ELF | source: `kernel/src/sched/`, `kernel/src/process/` |
| Syscall ABI and dispatch | source: `shared/abi/`, `kernel/src/syscall/` |
| VFS, RedoxFS, procfs, pipe | `docs/modules/filesystem.md` |
| Identity, capabilities, sandbox, audit | `docs/modules/security-model.md`, source: `kernel/src/security/`, `kernel/src/syscall/sys_security.rs` |
| POSIX infrastructure and general-purpose primitives | `docs/modules/posix-infrastructure.md` |
| Architecture review / known defects | `docs/architecture-review-2026-10-26.md` |
| AHCI, keyboard, RTC, VGA | source: `kernel/src/platform/`, `kernel/src/graphics/` |
| devmgr, service managers, TTY | `docs/modules/devmgr-design.md`, `docs/modules/service-architecture.md`, `docs/modules/tty-design.md` |
| 全屏 TUI 组件库 textkit | `docs/modules/textkit.md`, `docs/design-proposals/0008-textkit.md` |
| 全屏 TUI 交互设计（config/sysmgr/devmgr/editor） | `docs/design-proposals/0009-textkit-interaction-redesign.md`, `docs/modules/textkit.md` |
| devmgr/sysmgr 前台管理 TUI | `docs/design-proposals/0007-management-tui.md`, `docs/modules/textkit.md` |
| GDB stub debugging | `docs/modules/gdb-stub-design.md` |
| User programs, libc/libsystem | source: `userspace/`, `drivers/` |
| 构建环境 / 换机器可编译 / 第三方依赖拉取 | `docs/modules/build-environment.md` |
| 系统配置工具 `config`（TUI/批处理、用户变量） | `docs/design-proposals/0006-system-config.md`, `docs/modules/textkit.md`, source: `userspace/tools/config/`, `userspace/libs/libconfig/` |

## Invariants

- Keep syscall ABI, syscall numbers, disk layout, and user address layout compatible.
- Page tables, COW, boot assembly, linker scripts, and target JSON are high-risk.
- Before editing, locate direct callers with `rg`; verify only the narrowest relevant check.
- Do not scan the entire `userspace/` tree or historical documentation for a narrow task.
- **禁止提交机器相关绝对路径。** 构建脚本、cargo 配置、测试代码里不允许出现
  `C:/msys64`、`D:/formasrc`、`C:/Users/<name>`、`/home/<user>` 这类路径——
  这类路径等于在仓库里写死"只有这台电脑能编过"。一律用 `__dirname` / 仓库根
  相对推导，或从环境变量取；机器相关的 linker 路径由 `build.js` 在构建期用
  `--config` 注入。详见 `docs/modules/build-environment.md`。
- **单一职责：同一件事只能有一个模块、一个 API 做。**
  绝不出现"同功能多个实现/多个 API/多个计数器"并存。新增能力时先找现有
  的唯一入口并扩展它；若必须替换，就在同一次改动里删掉旧路径（并同步更新
  测试与文档）。典型反面例子（本仓库实际踩过）：
  * 输入链路同时存在 `kbdout` 共享环、`uartchan`、`SYS_UDRV_INPUT_INJECT`、
    pty 写入四套计数，口径不一致导致连续五次误判；
  * 诊断打印同时存在 `serial_line` / `serial_hex_line` / `dmesg::log` /
    `klog` / `err::warn` 多条路径。结构化事件统一走 `kernel/src/core/diag.rs`
    （`Domain → code → a/b/c`），不要再新增平行通道。

## Verification

The custom JSON target needs `-Zbuild-std` (the toolchain's prebuilt
`x86_64-unknown-none` std is stale vs. rustc, so `core` must be rebuilt from
`rust-src`). Plain `cargo check --target kernel/x86_64-unknown-none.json` fails with
"couldn't find crate `core`". Use:

```
cargo check "-Zbuild-std=core,alloc,compiler_builtins" "-Zbuild-std-features=compiler-builtins-mem" -Zjson-target-spec --target kernel/x86_64-unknown-none.json
```

`node build.js test`
`node boot/test/run_tests.js <name>`

概率型回归（低频问题只有重复跑才看得到）：

```
node tools/soak.js                 # 核心 19×10 + fpm×20 + udrvprobe×20
node tools/soak.js --core 2 --fpm 5
```

失败现场归档在 `target/soak-<时间>/`（完整串口 + 运行日志；失败 rootfs 由
`FORMA_KEEP_DISK=1` 保留）。**单次通过不算过**：改调度/驱动/输入链路后至少跑
一轮 soak。

### 还原/拷贝代码后必须强制重编译

从备份还原的文件会保留**旧 mtime**，`cargo` 会判定"未修改"而跳过重编译，
镜像里仍是旧二进制（现象："改了没效果"）。还原后先刷新 mtime 或
`cargo clean`，构建后用 `boot/test/sym.js` / 二进制字符串确认新代码进了镜像。

### 启动"概率失败"先分清是 guest 还是宿主 QEMU

宿主 QEMU 自身 abort 时 guest 没有任何记录：串口戛然而止、
`info registers` 为空、`_login_*.log` 出现 `(qemu exited code=3)` +
`bql_lock_impl: assertion failed`。

**已定位（2026-11-10）**：QEMU 11.0.3 / 11.0.50 本身没问题（只跑 OVMF
100 s 稳定；仓库还原前的 HEAD 内核也能稳定跑）。该 abort 是**还原进来的
那份 WIP kernel** 触发的 —— gdb 显示它发生在 vCPU 线程里"已持 BQL 再取
一次"，guest 无三重错误。以 HEAD 为基座 + 最小修复后不再出现
（`-m 1G -smp 4`：3/4 直接登录进 shell）。

排障手段：`FORMA_DAEMON_RETRY_QEMU=<n>`（宿主 abort 自动重试）、
`FORMA_QEMU_TCG_SINGLE`、`FORMA_QEMU_DISPLAY`、`FORMA_QEMU_DEBUG=int,in_asm`
（QEMU 事件/翻译块日志）。
