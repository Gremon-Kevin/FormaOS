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
node build.js          # build kernel, userspace and disk image
node build.js test     # build and run regression tests
node build.js run      # build and start QEMU
node build.js fpm      # build only the fpm package manager (Forma target)
```

Toolchain requirements: Rust from `rust-toolchain.toml`, Node.js, NASM and
`qemu-system-x86_64`. QEMU is resolved from `PATH`, or from the `QEMU`
environment variable when it is installed elsewhere.
On Windows, `build.js` uses Rust's GNU host toolchain by default to avoid the
MSYS `link.exe` conflict; set `FORMA_RUSTUP_TOOLCHAIN` to select another
installed toolchain.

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
- `/System/bin` contains image-injected, non-bundle system executables
  (TCB, recovery and system management); it must not contain tests.
  Replaceable system commands live in `/Apps/system/coreutils`; test programs
  live in `/Apps/system/tests` and only appear in the test image profile.
- Image contents, build targets, dynamic build projects, and focused-test
  dependencies are declared in `boot/image/image_config.json` and
  `boot/test/test_manifest.json`; do not duplicate those lists in build scripts.
- The kernel generates its default `PATH` from the image manifest. The shell
  searches `$PATH`, and command completion enumerates its first directory.
- `*/target/`, `disk.img`, `boot/loader/esp/`, logs, and
  `boot/test/fixtures/*.img` are generated artifacts.

## Documentation

- [Filesystems and VFS](docs/modules/filesystem.md)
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
