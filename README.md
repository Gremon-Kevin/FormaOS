# FormaOS

FormaOS is an x86_64 Rust operating system. It boots through a two-stage BIOS
loader, enters long mode, and starts Ring 3 programs backed by upstream Rust
`std` for the FormaOS target. The persistent root filesystem is RedoxFS,
mounted through the VFS abstraction.

The normal QEMU machine is Q35 with AHCI. The image builder creates a RedoxFS
root partition at LBA 1024; regenerate `disk.img` after changing its layout.

## Quick Start

Read [AGENTS.md](AGENTS.md) for repository rules and
[.claude/architecture.md](.claude/architecture.md) for the architecture map.
Use only the relevant document under `docs/modules/` for a narrow task.

```text
node build.js          # build kernel, userspace and disk image
node build.js test     # build and run regression tests
node build.js run      # build and start QEMU
```

Toolchain requirements: Rust from `rust-toolchain.toml`, Node.js, NASM and
`qemu-system-x86_64`. QEMU is resolved from `PATH`, or from the `QEMU`
environment variable when it is installed elsewhere.
On Windows, `build.js` uses Rust's GNU host toolchain by default to avoid the
MSYS `link.exe` conflict; set `FORMA_RUSTUP_TOOLCHAIN` to select another
installed toolchain.

The kernel obtains `redoxfs` 0.9.1 from crates.io. Image assembly additionally
needs the upstream archiver; install it with
`cargo install redoxfs --version 0.9.1 --bin redoxfs-ar`. The builder resolves
it through `REDOXFS_AR`, then `PATH`, then `REDOXFS_DIR` for a local upstream
checkout. No sibling `redoxfs` directory is required.

## Layout

```text
boot/                  UEFI loader, ESP packaging, root image, and regression tools
src/core/              architecture, memory, scheduler and synchronization
src/subsystem/         processes, VFS, IPC and syscalls
src/modules/           drivers, RedoxFS, procfs and graphics
userspace/forma-libc/  FormaOS libc adapter used by the std build
userspace/forma-sys/   syscall ABI and platform support for Ring 3 programs
userspace/<program>/   init, login, shell and command-line programs
docs/modules/          concise AI context by subsystem
```

## Architecture Contracts

- Kernel target: `x86_64-unknown-none`; std userspace uses `x86_64-forma.json`.
- Syscall ABI and numbers are shared by `int 0x80` and `syscall/sysret`.
- VFS routes to RedoxFS or ProcFS; callers must not depend on filesystem internals.
- `/System/bin` is restricted to `init`, `login`, and `sh`; replaceable command-line tools live in `/Tools/coreutils`.
- Image contents, build targets, dynamic build projects, and focused-test
  dependencies are declared in `boot/image_config.json` and
  `boot/test_manifest.json`; do not duplicate those lists in build scripts.
- The kernel generates its default `PATH` from the image manifest. The shell
  searches `$PATH`, and command completion enumerates its first directory.
- `target/`, `userspace/target/`, images, logs, and `boot/.redoxfs-image/` are
  generated artifacts.

## Documentation

- [Kernel and boot](docs/modules/kernel.md)
- [Memory and synchronization](docs/modules/memory.md)
- [Scheduler, processes and ELF](docs/modules/scheduler.md)
- [Syscalls](docs/modules/syscall.md)
- [Filesystems and IPC](docs/modules/filesystem.md)
- [Drivers](docs/modules/drivers.md)
- [Userspace](docs/modules/userspace.md)
- [Bug solutions](docs/bugs.md)
- [Changelog](docs/CHANGELOG.md)

Historical records are not default context. Read `docs/bugs.md` only for the
relevant bug entry; append new release notes and bug fixes without rereading
the full history.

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
