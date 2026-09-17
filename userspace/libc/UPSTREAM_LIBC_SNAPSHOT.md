# Upstream libc declaration snapshot

`third_party/libc-0.2.189` is an in-tree snapshot of the upstream `libc`
crate's source declarations for the x86_64 POSIX compatibility layer.

- Version: `0.2.189`
- License: MIT OR Apache-2.0; see the copied license files in that directory.
- Update source: a released upstream `libc` crate, copied into this repository.

The snapshot is a declaration reference only. FormaOS keeps `target_os =
"forma"`; it must not select Linux's syscall ABI or link against a host C
library. Public declarations are added to `src/linux_compat.rs`, while each
call is either forwarded to an existing Forma libc wrapper or deliberately
returns `ENOSYS` until a matching kernel facility is implemented.
