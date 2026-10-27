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
| GDB stub debugging | `docs/modules/gdb-stub-design.md` |
| User programs, libc/libsystem | source: `userspace/`, `drivers/` |

## Invariants

- Keep syscall ABI, syscall numbers, disk layout, and user address layout compatible.
- Page tables, COW, boot assembly, linker scripts, and target JSON are high-risk.
- Before editing, locate direct callers with `rg`; verify only the narrowest relevant check.
- Do not scan the entire `userspace/` tree or historical documentation for a narrow task.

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
