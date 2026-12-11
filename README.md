# FormaOS

**A hand-written x86_64 operating system in Rust: own boot chain, own kernel, own
IPC, own compositor — running unmodified Rust `std` programs in Ring 3.**

[![License](https://img.shields.io/badge/license-BSD--3--Clause-blue.svg)](LICENSE)
[![Language](https://img.shields.io/badge/kernel-Rust-orange.svg)](kernel/src)
[![Arch](https://img.shields.io/badge/arch-x86__64-lightgrey.svg)](kernel/src/arch)
[![Status](https://img.shields.io/badge/status-active%20development-yellow.svg)](#current-status)

FormaOS boots through a two-stage BIOS loader, enters long mode, and hands
control to Ring 3 programs backed by **upstream Rust `std`** — not a custom
runtime. The persistent root filesystem is **RedoxFS**, reached through a VFS
that also serves ProcFS and device services. Drivers run as user-space services,
the compositor speaks a native `wire` protocol, and every program on the disk is
an installable **fpm** bundle.

This is a research-grade system, not a product. It boots, it schedules, it draws,
it talks — and it is developed in the open, one commit at a time.

---

## Highlights

**Kernel**

- Own two-stage BIOS bootloader → long mode → kernel; no GRUB, no UEFI shim.
- Virtually-mapped higher-half kernel, per-process address spaces, demand paging,
  copy-on-write, huge pages.
- LZ4-compressed swap pool (zram-style): pages are compressed into a bounded pool
  instead of hitting a disk.
- Multi-core scheduling with cross-core wakeups; POSIX `fork`/`exec`/`wait`,
  signals, `int 0x80` **and** `syscall`/`sysret` entry paths sharing one ABI.
- Loadable `.kmod` kernel modules for storage, USB and GPU bring-up; everything
  else lives in user space.

**IPC and services**

- One primitive — **ports** — for everything: message queues, waits, and
  capability rights. File descriptors are ports with a POSIX face.
- A declarative service manager: `/System/etc/services.conf` states name, path,
  restart policy and optional `pipefrom`, so adding a service is a config change,
  not a rebuild.
- User-space drivers (`devmgr`, `netdrv`) and a user-space TCP/IP stack
  (`netstack`); the kernel's socket layer is a record-queue port plus metadata,
  with no protocol code inside the kernel.
- `dsm` shared-memory channels (SPSC rings + frame pools) for zero-copy paths
  between driver, compositor and client.

**Graphics**

- `compd`, a native compositor, drives `virtio-gpu`; clients speak **Wire**
  (port + capability) instead of a socket-based display protocol.
- `Workbench`, the desktop shell, is an ordinary Ring 3 program in the boot chain.
- Text-first UI is a first-class subsystem: `tty`/`pty` pairs, console protocol
  core shared by kernel and `libsystem`, and a dedicated TextKit design.

**Filesystem and packaging**

- RedoxFS root mounted through VFS; ProcFS and device back-ends plug in at the
  same seam.
- `fpm` — the package manager — installs every system program as a
  `system: true` bundle under `/Apps/system/<name>/`; `/System` holds only
  libraries, fonts, drivers and shared data.
- The kernel derives its default `PATH` from the image manifest.

---

## Architecture at a glance

```text
┌──────────────────────────────────────────────────────────────────────┐
│  Applications            shell · editor · ps · config · Workbench    │
├──────────────────────────────────────────────────────────────────────┤
│  Services (Ring 3)   init · sysmgr · greetd · login · sessiond       │
│                      devmgr · netdrv · netstack · tty · compd · dockd │
├──────────────────────────────────────────────────────────────────────┤
│  Libraries           libc · libsystem · libos (std entry) · dynlinker │
├──────────────────────────────────────────────────────────────────────┤
│  Kernel              sched · mm · vfs · ipc (ports) · socket · syscall│
│                      arch (x86_64) · graphics · security · sync       │
├──────────────────────────────────────────────────────────────────────┤
│  Boot                stage1 → stage2 → long mode → kernel             │
└──────────────────────────────────────────────────────────────────────┘
```

---

## Quick start

### Requirements

| Tool | Notes |
|---|---|
| Rust | channel pinned by `rust-toolchain.toml` (nightly, `x86_64-pc-windows-gnu` host) |
| Node.js | ≥ 18 — `build.js` is the single build entry point |
| MinGW gcc + clang | linker and C runtime pieces |
| bash | used by parts of the build orchestration |
| `qemu-system-x86_64` | only for `run` / `test`; resolved from `PATH` or `$QEMU` |

`node build.js doctor` prints the exact install command for every missing item;
the full matrix lives in
[docs/modules/build-environment.md](docs/modules/build-environment.md).

### Build and run

```bash
node build.js doctor      # environment self-check with actionable fixes
node build.js deps        # pre-fetch third-party sources (zsh, libc++, UCA, FreeBSD libc)
node build.js build       # kernel + userspace + disk image
node build.js run         # boot the image in QEMU
node build.js test        # build and run the regression suite
node build.js check       # compile-only fast path
node build.js verify      # architecture invariants
node build.js fpm         # build only the package manager
node build.js clean
```

Nothing in the tree hard-codes a machine path: the rustup channel is derived from
the host triple, the Forma linker wrapper is injected by `build.js` through
`--config`, and every tracked cargo config names bare programs resolved via
`PATH`. A fresh clone builds on any Windows machine with the environment above;
set `FORMA_RUSTUP_TOOLCHAIN` to pick a different channel. The kernel consumes the
vendored `third_party/redoxfs/` path dependency, so no crates.io download is
needed for the filesystem.

---

## Repository layout

```text
boot/loader/           BIOS bootloader source, assets and docs
boot/image/            image layout, profiles, RedoxFS image builder
boot/test/             QEMU harness, regression cases and fixtures
kernel/src/            arch, mm, sched, vfs, ipc, socket, syscall, graphics
drivers/kernel/        loadable .kmod drivers (ahci, nvme, virtio-blk, virtio-gpu, xhci)
drivers/user/          user-space driver services
userspace/libs/        libc, libsystem, libos, dynlinker, shared-memory channels
userspace/services/    init, sysmgr, greetd, login, sessiond, devmgr, compd, dockd, tty, netdrv, netstack
userspace/tools/       shell, editor, ps, config, diskutils, forma-target
userspace/tests/       functional, stress and probe binaries
packages/fpm/          package manager (self-contained workspace)
shared/abi/            syscall numbers, structures and wire formats
shared/concore/        console protocol core shared by kernel and libsystem
third_party/           vendored dependencies, forks and local patches
tools/build/           modular build orchestration
docs/                  architecture, modules, design proposals, history
```

---

## Design contracts

These are load-bearing rules, not style preferences.

1. **One syscall ABI, two entry paths.** `int 0x80` and `syscall`/`sysret` share
   the same numbers and structures; `shared/abi` is the only source of truth.
2. **Ports are the only IPC primitive.** Sockets, pipes, shared-memory channels
   and service RPC are all ports with capability rights.
3. **The kernel runs no protocol stacks.** TCP/IP lives in `netstack`; the kernel
   keeps a binding table and a record queue.
4. **VFS is the only filesystem seam.** Callers never touch RedoxFS internals;
   ProcFS and device back-ends attach behind the same interface.
5. **Everything installed is an fpm bundle.** System programs live under
   `/Apps/system/<name>/`; `/System` carries libraries only. `/System/bin` does
   not exist.
6. **Manifests, not build scripts, declare contents.** Image files, build
   targets, dynamic projects and focused-test dependencies live in
   `boot/image/image_config.json` and `boot/test/test_manifest.json`.
7. **Native first, compatibility second.** The system protocol is `wire`; Wayland
   and X11 bridges are a fallback capability, currently shelved (see below).

---

## Current status

Working today: BIOS boot to Ring 3, SMP scheduling, RedoxFS root with fpm
installed system, `tty`/`pty`, shell and coreutils, `login` → session →
`Workbench` desktop via `compd` on `virtio-gpu`, AHCI/NVMe/virtio-blk storage,
XHCI USB, compressed swap, `gdb` stub for kernel debugging.

In progress: window-manager semantics and multi-window polish in `compd`,
`libwire` (the Rust client binding for Wire), user-space networking breadth in
`netstack`, `libc++`/`libsystem` completion, and the TextKit interaction model.

Shelved on purpose: Wayland (`wlbridge`) and X11 (Xwayland) compatibility. The
design is kept on paper in
[docs/modules/gui-design.md](docs/modules/gui-design.md) §17 and resumes only
with a new decision; until then FormaOS is a native-only stack.

Known gaps are tracked in [docs/history/CHANGELOG.md](docs/history/CHANGELOG.md)
and the design proposals under [docs/design-proposals/](docs/design-proposals).

---

## Documentation

Start with [AGENTS.md](AGENTS.md) for repository rules, then read only the
document for the subsystem you are touching.

| Area | Document |
|---|---|
| Build environment and portability | [docs/modules/build-environment.md](docs/modules/build-environment.md) |
| Filesystem and VFS | [docs/modules/filesystem.md](docs/modules/filesystem.md) |
| Service architecture | [docs/modules/service-architecture.md](docs/modules/service-architecture.md) |
| Shared-memory channels (dsm) | [docs/modules/dsm-design.md](docs/modules/dsm-design.md) |
| GUI stack and Wire protocol | [docs/modules/gui-design.md](docs/modules/gui-design.md) |
| Text UI and TextKit | [docs/modules/text-ui-design.md](docs/modules/text-ui-design.md) |
| TTY and PTY | [docs/modules/tty-design.md](docs/modules/tty-design.md) |
| Security model | [docs/modules/security-model.md](docs/modules/security-model.md) |
| POSIX infrastructure | [docs/modules/posix-infrastructure.md](docs/modules/posix-infrastructure.md) |
| Networking | [docs/architecture/NETWORK.md](docs/architecture/NETWORK.md) |
| Concurrency | [docs/architecture/CONCURRENCY.md](docs/architecture/CONCURRENCY.md) |
| Kernel module tree | [docs/architecture/MODULE-TREE.md](docs/architecture/MODULE-TREE.md) |
| Design proposals | [docs/design-proposals/](docs/design-proposals) |
| Changelog | [docs/history/CHANGELOG.md](docs/history/CHANGELOG.md) |

---

## Contributing

- Read [AGENTS.md](AGENTS.md) first. It defines the language policy, the
  vendoring rules and the invariants that must not regress.
- Keep one concern per change, and land it with a regression case under
  `boot/test/cases/` when the behavior is observable from user space.
- Never duplicate manifest data in scripts; extend the manifest.
- `node build.js verify` and `node build.js test` must pass before a push.

---

## License

BSD 3-Clause — see [LICENSE](LICENSE).

Copyright (c) 2026, Gremon-Kevin.
