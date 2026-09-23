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
```

Toolchain requirements: Rust from `rust-toolchain.toml`, Node.js, NASM and
`qemu-system-x86_64`. QEMU is resolved from `PATH`, or from the `QEMU`
environment variable when it is installed elsewhere.
On Windows, `build.js` uses Rust's GNU host toolchain by default to avoid the
MSYS `link.exe` conflict; set `FORMA_RUSTUP_TOOLCHAIN` to select another
installed toolchain.

The kernel uses the vendored `redoxfs-0.9.1-fixed/` path dependency (no
crates.io download). Image assembly uses the host archiver built from the
same vendor tree; `build.js` points `REDOXFS_AR` at it automatically.

## Layout

```text
boot/                  UEFI loader, ESP packaging, root image, and regression tools
src/core/              architecture, memory, scheduler and synchronization
src/subsystem/         processes, VFS, IPC and syscalls
src/modules/           drivers, RedoxFS, procfs and graphics
userspace/libc/        libc declarations and FormaOS adapter used by the std build
userspace/libsystem/   libsystem.so: dynamic runtime (syscall wrappers, POSIX layer)
userspace/<program>/   init, login, shell and command-line programs
redoxfs-0.9.1-fixed/   vendored RedoxFS 0.9.1 (kernel dependency + host archiver)
docs/modules/          concise AI context by subsystem
```

## Architecture Contracts

- Kernel target: `x86_64-unknown-none`; userspace targets use
  `userspace/x86_64-forma-dynamic.json`.
- Syscall ABI and numbers are shared by `int 0x80` and `syscall/sysret`.
- VFS routes to RedoxFS, ProcFS, or the Dev/Sys service backends; callers must
  not depend on filesystem internals.
- `/System/bin` is restricted to `init`, `login`, and `sh`; replaceable
  command-line tools live in `/Tools/coreutils`.
- Image contents, build targets, dynamic build projects, and focused-test
  dependencies are declared in `boot/image_config.json` and
  `boot/test_manifest.json`; do not duplicate those lists in build scripts.
- The kernel generates its default `PATH` from the image manifest. The shell
  searches `$PATH`, and command completion enumerates its first directory.
- `target/`, `userspace/target/`, images, logs, and `boot/.redoxfs-image/` are
  generated artifacts.

## Documentation

- [Filesystems and VFS](docs/modules/filesystem.md)
- [DSM design](docs/modules/dsm-design.md)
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
