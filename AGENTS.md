# FormaOS AI Entry

## Read Budget

1. Read this file first.
2. Read exactly one relevant `docs/modules/*.md`, then only its direct source files.
3. Consult `.claude/architecture.md` only for cross-module work. It is an index, not required reading.
4. Never read `target/`, `userspace/target/`, `disk.img`, generated images, logs, or `docs/CHANGELOG.md` by default.
5. Read only the relevant entry in `docs/bugs.md`; append to `CHANGELOG.md` without reading it.

## Task Routing

| Scope | Read first |
|---|---|
| Boot, traps, GDT, APIC, SMP | `docs/modules/kernel.md` |
| PMM, VMM, COW, mappings | `docs/modules/memory.md` |
| Processes, scheduler, ELF | `docs/modules/scheduler.md` |
| Syscall ABI and dispatch | `docs/modules/syscall.md` |
| VFS, RedoxFS, procfs, pipe | `docs/modules/filesystem.md` |
| Identity and permissions | `docs/modules/security.md` |
| AHCI, keyboard, RTC, VGA | `docs/modules/drivers.md` |
| libos, user programs, shell | `docs/modules/userspace.md` |
| Cross-module risk work | `docs/modules/risk-map.md` |

## Invariants

- Keep syscall ABI, syscall numbers, disk layout, and user address layout compatible.
- Page tables, COW, boot assembly, linker scripts, and target JSON are high-risk.
- Before editing, locate direct callers with `rg`; verify only the narrowest relevant check.
- Do not scan the entire `userspace/` tree or historical documentation for a narrow task.

## Verification

`cargo check --target x86_64-unknown-none.json`  
`node build.js test`  
`node boot/run_tests.js <name>`
