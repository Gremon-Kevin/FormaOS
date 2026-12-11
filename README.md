# FormaOS

FormaOS is an x86_64 Rust operating system. It boots through a two-stage BIOS
loader, enters long mode, and starts Ring 3 programs backed by upstream Rust
`std` for the FormaOS target. The persistent root filesystem is RedoxFS,
mounted through the VFS abstraction.

The normal QEMU machine is Q35 with AHCI. The image builder creates a RedoxFS
root partition at LBA 1024; regenerate `disk.img` after changing its layout.

## Quick Start

Read [AGENTS.md](AGENTS.md) for repository rules, and only the relevant
document under `docs/modules/` for a narrow task.

```text
node build.js doctor   # 环境自检：缺什么就给可执行的安装命令
node build.js deps     # 预拉第三方源码（zsh / libc++ / UCA / FreeBSD libc）
node build.js          # build kernel, userspace and disk image
node build.js test     # build and run regression tests
node build.js run      # build and start QEMU
node build.js fpm      # build only the fpm package manager (Forma target)
```

Toolchain requirements: Rust from `rust-toolchain.toml`, Node.js (>= 18),
MinGW gcc, clang, bash and `qemu-system-x86_64` (QEMU only for `run`/`test`).
QEMU is resolved from `PATH`, or from the `QEMU` environment variable when it
is installed elsewhere. `node build.js doctor` prints the exact install
commands per missing item; the full matrix and troubleshooting live in
[docs/modules/build-environment.md](docs/modules/build-environment.md).

Nothing in the tree hard-codes a machine path: the rustup channel is derived
from the host triple, the Forma linker wrapper path is injected by `build.js`
through `--config`, and every tracked cargo config only names bare programs
resolved via `PATH`. A fresh clone therefore builds on any Windows machine with
the environment above; set `FORMA_RUSTUP_TOOLCHAIN` to pick a different channel.

The kernel uses the vendored `third_party/redoxfs/` path dependency (no
crates.io download). Image assembly uses the host archiver built from the
same vendor tree; `build.js` points `REDOXFS_AR` at it automatically.

## Layout

```text
boot/loader/           UEFI bootloader source, assets and docs
boot/image/            image layout, profiles, RedoxFS image builder
boot/test/             QEMU harness, regression cases and fixtures
kernel/src/            architecture, memory, scheduler, VFS, IPC and syscalls
drivers/kernel/        loadable .kmod drivers
drivers/user/          user-space driver services
userspace/libs/        libc, libsystem, dynlinker, dynlib and runtime libraries
userspace/services/    init, login, sysmgr, devmgr, tty and netstack
userspace/tools/       shell, ps, edit, diskutils and diagnostics
userspace/tests/       functional, stress and probe binaries
packages/fpm/          package manager (self-contained workspace)
shared/abi/            syscall numbers, structures and wire formats
shared/concore/        console protocol core shared by kernel and libsystem
third_party/           vendored dependencies, forks and local patches
tools/build/           modular build orchestration
assets/                fonts and icons
docs/modules/          concise AI context by subsystem
```

## Architecture Contracts

- Kernel target: `kernel/x86_64-unknown-none.json`; userspace target:
  `userspace/x86_64-forma.json`.
- Syscall ABI and numbers are shared by `int 0x80` and `syscall/sysret`;
  `shared/abi` is the only source of syscall numbers.
- VFS routes to RedoxFS, ProcFS, or the Dev/Sys service backends; callers must
  not depend on filesystem internals.
- Every system program is an fpm `system: true` bundle under
  `/Apps/system/<name>/`; the kernel boots `/Apps/system/init/init`. `/System`
  holds only libraries, fonts, drivers and shared data. `/System/bin` does not
  exist. Test programs live in `/Apps/system/tests` and only appear in the test
  image profile.
- Image contents, build targets, dynamic build projects, and focused-test
  dependencies are declared in `boot/image/image_config.json` and
  `boot/test/test_manifest.json`; do not duplicate those lists in build scripts.
- The kernel generates its default `PATH` from the image manifest. The shell
  searches `$PATH`, and command completion enumerates its first directory.
- `*/target/`, `disk.img`, `boot/loader/esp/`, logs, and
  `boot/test/fixtures/*.img` are generated artifacts.

## Documentation

- [Filesystems and VFS](docs/modules/filesystem.md)
- [Build environment and portability](docs/modules/build-environment.md)
- [Security model](docs/modules/security-model.md)
- [POSIX infrastructure](docs/modules/posix-infrastructure.md)
- [Architecture review 2026-10-26](docs/architecture-review-2026-10-26.md)
- [devmgr design](docs/modules/devmgr-design.md)
- [Service architecture](docs/modules/service-architecture.md)
- [TTY design](docs/modules/tty-design.md)
- [GDB stub design](docs/modules/gdb-stub-design.md)
- [Changelog](docs/CHANGELOG.md)

Historical records are not default context. Append new release notes without
rereading the full history.

## Current Release

v0.21.0 (2026-08-13) records the 64-bit address/metadata migration, dynamic
userspace ABI work, ATA removal, and the current RedoxFS/Q35-AHCI boot path.
v0.20.0 (2026-08-10) stabilized the RedoxFS/Q35-AHCI boot path and the first
Ring 3 transition, restores login/shell/external std program execution, and
moves ordinary tools to `/Tools/coreutils`. The focused QEMU regression
`node build.js test shell tools_completion hello stdhello` passes. Generated
`target/` directories, images, and serial logs are excluded from version control.
Network sockets are not available yet: the libc socket API still returns
`ENOSYS` until a NIC driver and an IP stack are added to the kernel.
