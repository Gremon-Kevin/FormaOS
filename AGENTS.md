# FormaOS AI Entry

## Read Budget

1. Read this file first.
2. Read exactly one relevant `docs/modules/*.md`, then only its direct source files.
3. Never read `target/`, `userspace/target/`, `disk.img`, generated images, logs, or `docs/CHANGELOG.md` by default.

## Task Routing

| Scope | Read first |
|---|---|
| Boot, traps, GDT, APIC, SMP | source: `src/core/arch/`, `src/core/boot/` |
| PMM, VMM, COW, mappings | source: `src/core/memory/` |
| Processes, scheduler, ELF | source: `src/core/scheduler/`, `src/subsystem/process/` |
| Syscall ABI and dispatch | source: `abi/syscall_numbers.rs`, `src/subsystem/syscall/` |
| VFS, RedoxFS, procfs, pipe | `docs/modules/filesystem.md` |
| Identity and permissions | source: `src/subsystem/security.rs` |
| AHCI, keyboard, RTC, VGA | source: `src/modules/driver/`, `src/modules/graphics/` |
| DSM, service managers, TTY | `docs/modules/dsm-design.md`, `docs/modules/service-architecture.md`, `docs/modules/tty-design.md` |
| GDB stub debugging | `docs/modules/gdb-stub-design.md` |
| User programs, libc/libsystem | source: `userspace/` |

## Invariants

- Keep syscall ABI, syscall numbers, disk layout, and user address layout compatible.
- Page tables, COW, boot assembly, linker scripts, and target JSON are high-risk.
- Before editing, locate direct callers with `rg`; verify only the narrowest relevant check.
- Do not scan the entire `userspace/` tree or historical documentation for a narrow task.

## Verification

The custom JSON target needs `-Zbuild-std` (the toolchain's prebuilt
`x86_64-unknown-none` std is stale vs. rustc, so `core` must be rebuilt from
`rust-src`). Plain `cargo check --target x86_64-unknown-none.json` fails with
"couldn't find crate `core`". Use:

```
cargo check "-Zbuild-std=core,alloc,compiler_builtins" "-Zbuild-std-features=compiler-builtins-mem" -Zjson-target-spec --target x86_64-unknown-none.json
```

`node build.js test`
`node boot/run_tests.js <name>`
