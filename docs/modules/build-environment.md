# 构建环境与可移植性

本仓库的目标是：**任何一台机器，clone 下来、装好编译环境，就能直接
`node build.js`**。不允许出现"只有某台电脑能编过"的情况。

本文档说明编译环境、自检方式、第三方源码的获取，以及一条硬性约定
——仓库里禁止提交机器相关绝对路径。

## 1. 一次性准备（Windows）

| 依赖 | 用途 | 安装 |
|---|---|---|
| Node.js ≥ 18 | 构建编排（`build.js`、镜像打包、测试驱动） | https://nodejs.org/ 或 `winget install OpenJS.NodeJS.LTS` |
| rustup + 工具链 | 内核/用户态编译（`-Zbuild-std`） | 见下 |
| MinGW gcc | 宿主链接（build-std 产物、C 程序） | `winget install MSYS2.MSYS2`，再 `pacman -S mingw-w64-x86_64-gcc` |
| clang | libc++/zsh 交叉编译（镜像可选组件） | `pacman -S mingw-w64-x86_64-clang` |
| bash（MSYS2 或 Git for Windows） | zsh `configure/make` | MSYS2 自带；Git 自带 `C:/Program Files/Git/bin/bash.exe` |
| QEMU | 仅 `node build.js run` / `test` 需要 | `winget install SoftwareFreedomConservancy.QEMU` |

Rust 工具链：

```text
rustup toolchain install nightly-x86_64-pc-windows-gnu
rustup component add --toolchain nightly-x86_64-pc-windows-gnu rust-src llvm-tools
```

为什么是 `-gnu`：MSVC 的 `link.exe` 与本仓库的 MinGW/rust-lld 链接链冲突。
`build.js` 会按**宿主三元组**自己推导通道名（不是写死的），所以换机器、
换架构、改 rustup 安装位置都不用动脚本；需要特殊通道时用
`FORMA_RUSTUP_TOOLCHAIN` 覆盖。

## 2. 先自检：`node build.js doctor`

```text
node build.js doctor
```

输出每项依赖的 `OK / WARN / FAIL`，缺失项直接给出可执行的安装命令。
`FAIL` 是硬性阻断（缺了必然编不过），`WARN` 只影响 `run`/`test` 或镜像里
的可选组件（QEMU、nasm、clang 等）。

`build` / `test` / `run` 开始前也会跑同一套硬性检查，避免把问题拖到
链接阶段变成一句看不懂的 `linker not found`。

## 3. 第三方源码：首次构建自动拉取

以下目录**不入库**（体积大、可复现），缺了会被 `build.js` 自动拉取一次，
写入 `third_party/.cache/` 或对应目录，之后可离线复用：

| 目录 | 脚本 | 内容 |
|---|---|---|
| `third_party/zsh` | `tools/fetch_zsh.js` | zsh 5.9.2 源码（镜像里的 shell 与 `chello`） |
| `third_party/llvm` | `tools/fetch_libcxx.js` | libc++/libc++abi 子集（`libc++.so`） |
| `third_party/uca` | `tools/fetch_uca.js` | Unicode 排序权重表 |
| `third_party/freebsd` | `tools/fetch_freebsd_libc.js` | FreeBSD libc 子集（string/regex/libm） |
| `third_party/.cache/shadow-0.5.0` | `build.js` 内置 | shadow-utils 源码 |
| `third_party/.cache/sudo-rs-0.2.15` | `build.js` 内置 | sudo-rs crate |

所有下载都有 sha256 校验（脚本内置期望值）。想先集中拉取：

```text
node build.js deps
```

完全离线时设 `FORMA_NO_FETCH=1`，缺什么只告警、不联网。

## 4. 常用环境变量

| 变量 | 作用 |
|---|---|
| `FORMA_RUSTUP_TOOLCHAIN` | 覆盖工具链通道（默认按宿主推导） |
| `FORMA_CARGO` / `FORMA_RUSTC` | 直接指定 cargo / rustc（默认取自 rustup which） |
| `FORMA_MINGW_BIN` | 指定 MinGW bin 目录（默认 `where gcc` 推导） |
| `FORMA_CLANG` / `FORMA_CLANGXX` | 指定 clang / clang++ |
| `FORMA_BASH` | 指定 bash（zsh 构建用） |
| `FORMA_LLD` | 指定 rust-lld |
| `QEMU` | 指定 `qemu-system-x86_64`（只影响 run/test） |
| `FORMA_OFFLINE=1` | cargo 全部 `--offline` |
| `FORMA_NO_FETCH=1` | 禁止自动拉取第三方源码 |
| `FORMA_FORCE_BUILD=1` | 忽略镜像缓存，强制重建 `disk.img` |

## 5. 可移植性硬性约定

**仓库里（尤其是被跟踪的文件）禁止出现机器相关绝对路径**，包括
`C:/msys64/...`、`D:/formasrc/...`、`C:/Users/<name>/...`、`/home/<user>/...`。
这些东西会直接把"换机器就崩"写进 git 历史。正确做法：

- 路径一律由 `__dirname` / 仓库根相对推导，或从环境变量取；
- cargo 配置里写**裸程序名**（`gcc`、`forma-lld-wrapper.exe`），由 PATH 解析；
  `build.js` 在每次 cargo 调用前会把 `userspace/.cargo` 与 MinGW bin 前插到 PATH，
  并用 `--config target.x86_64-forma.linker=...` 注入仓库内绝对路径；
- 需要机器相关配置时，用 `--config` 在**构建期**注入，而不是写进 `.cargo/config.toml`；
- 测试取证/日志落盘统一走 `boot/test/fixtures`（`fixture()` 辅助函数），
  不写死盘符。

已按此约定修正的位置（可作为参考实现）：

- `userspace/.cargo/config.toml`（原 `C:/msys64/...`、`D:/formasrc/...`）
- `tools/build_zsh.js`（bash / clang / rust-lld 改为 PATH 探测 + 平台感知）
- `tools/build_libcxx.js`（rust-lld 的宿主三元组与文件名不再写死）
- `boot/test/cases/{bootprobe,boottime,fsmod,kbd2,shdbg,sudoprobe}.js`、`boot/test/_bootprobe.js`
- `tools/dev/rustc-wrapper.{cmd,js}`
- `userspace/libs/dynlinker/hostcheck/src/main.rs`（字体路径）

## 6. 当前平台支持范围

- **Windows x86_64（*_windows-gnu 宿主）**：完整支持，本文档即针对它。
- **Linux / macOS**：暂未支持。阻塞点：`forma-lld-wrapper.exe` 是 Windows
  二进制（`forma-lld-wrapper-linux.c` 仍写死旧沙箱路径）、MSYS 路径转换、
  QEMU/OVMF 参数差异。要落地需要单独一轮改造，不在当前范围内。

## 7. 常见故障

| 现象 | 原因 | 处理 |
|---|---|---|
| `couldn't find crate core` | 少了 `rust-src` 组件 | `rustup component add rust-src --toolchain <通道>` |
| `linker 'gcc' not found` | PATH 上没有 MinGW gcc | `node build.js doctor`，或设 `FORMA_MINGW_BIN` |
| `patch ... was not used in the crate graph` + 拉到 `libc 0.2.19x` | 根 `.cargo/config.toml` 缺失或 patch 路径不生效 | 确认根 `.cargo/config.toml` 存在（已入库） |
| 镜像缺少 `zsh` / `chello` / `libc++.so` | 第三方源码没拉取 | `node build.js deps` |
| `MSVC toolchain is unsupported` | rustup 默认宿主是 MSVC | 装 `nightly-x86_64-pc-windows-gnu`（或设 `FORMA_RUSTUP_TOOLCHAIN`） |
