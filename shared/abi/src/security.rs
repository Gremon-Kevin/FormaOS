// FormaOS security ABI: capability rights, sandbox policy, audit records.
//
// This file is included both as a normal crate module and, indirectly, by the
// libc crate through `#[path]` inclusion in a `#![no_core]` context.  Do not
// use derives or std-only constructs here.

// ---------------------------------------------------------------------------
// Capability rights (CapEntry.rights)
// ---------------------------------------------------------------------------
// These values are shared with the kernel and userspace.  CAP_CLOEXEC and
// CAP_NONBLOCK are descriptor flags carried in the same word; they are not
// transferable rights.
pub const CAP_READ: u32 = 1 << 0;
pub const CAP_WRITE: u32 = 1 << 1;
pub const CAP_MAP: u32 = 1 << 2;
pub const CAP_TRANSFER: u32 = 1 << 3;
pub const CAP_DUP: u32 = 1 << 4;
pub const CAP_NONBLOCK: u32 = 1 << 5;
pub const CAP_CLOEXEC: u32 = 1 << 31;
pub const CAP_ALL_RIGHTS: u32 =
    CAP_READ | CAP_WRITE | CAP_MAP | CAP_TRANSFER | CAP_DUP;
pub const CAP_FLAGS: u32 = CAP_NONBLOCK | CAP_CLOEXEC;

// Capability object type codes returned by cap_get_type / cap_query.
pub const CAP_TYPE_NONE: u32 = 0;
pub const CAP_TYPE_PORT_SEND: u32 = 1;
pub const CAP_TYPE_PORT_RECV: u32 = 2;
pub const CAP_TYPE_SIGNAL: u32 = 3;
pub const CAP_TYPE_SHM: u32 = 4;
pub const CAP_TYPE_NS: u32 = 5;
pub const CAP_TYPE_SANDBOX: u32 = 6;
pub const CAP_TYPE_FILE: u32 = 7;
pub const CAP_TYPE_PTY_MASTER: u32 = 8;
pub const CAP_TYPE_PTY_SLAVE: u32 = 9;
pub const CAP_TYPE_TIMERFD: u32 = 10;
pub const CAP_TYPE_SOCKET: u32 = 11;
pub const CAP_TYPE_STDIN: u32 = 12;
pub const CAP_TYPE_STDOUT: u32 = 13;
pub const CAP_TYPE_STDERR: u32 = 14;
/// POSIX 消息队列对象（mq_open 句柄）。
pub const CAP_TYPE_MQ: u32 = 15;

// cap_query output: { type: u32, rights: u32, reserved: u64 }
pub const CAP_INFO_SIZE: usize = 16;

// ---------------------------------------------------------------------------
// Sandbox policy
// ---------------------------------------------------------------------------
// Policies are monotonic: entering a sandbox can only add restrictions, never
// remove them.  A process inherits its policy across fork and exec.
pub const SB_PRIVILEGE_LOCKED: u32 = 1 << 0;
pub const SB_READONLY_FS: u32 = 1 << 1;
pub const SB_NO_EXEC: u32 = 1 << 2;
pub const SB_NO_NET: u32 = 1 << 3;
pub const SB_NO_DEV: u32 = 1 << 4;
pub const SB_NO_RAWIO: u32 = 1 << 5;
pub const SB_ALL: u32 = SB_PRIVILEGE_LOCKED
    | SB_READONLY_FS
    | SB_NO_EXEC
    | SB_NO_NET
    | SB_NO_DEV
    | SB_NO_RAWIO;

// sandbox_query_policy output:
//   { flags: u32, max_fds: u32, applied: u32, reserved: u32 }
// max_fds counts additional descriptors above stdio (0/1/2); 0 = unlimited.
pub const SANDBOX_INFO_SIZE: usize = 16;

// ---------------------------------------------------------------------------
// Privilege drop
// ---------------------------------------------------------------------------
// privilege_drop always makes the transition irreversible:
//   euid/egid/suid/sgid <- ruid/rgid
//   system_write <- false
//   privilege_locked <- true
// The only optional extra is clearing the supplementary group list.
pub const PRIV_DROP_GROUPS: u32 = 1 << 0;
pub const PRIV_DROP_ALLOWED: u32 = PRIV_DROP_GROUPS;

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------
pub const AUDIT_DAC: u32 = 1 << 0;
pub const AUDIT_CRED: u32 = 1 << 1;
pub const AUDIT_CAP: u32 = 1 << 2;
pub const AUDIT_SANDBOX: u32 = 1 << 3;
pub const AUDIT_EXEC: u32 = 1 << 4;
pub const AUDIT_NET: u32 = 1 << 5;
pub const AUDIT_ALL: u32 =
    AUDIT_DAC | AUDIT_CRED | AUDIT_CAP | AUDIT_SANDBOX | AUDIT_EXEC | AUDIT_NET;

// audit_read returns a packed array of fixed-size records (96 bytes):
//   seq: u64            (absolute, monotonically increasing, starting at 1)
//   pid: u32
//   uid: u32
//   class: u32          (AUDIT_*)
//   granted: u32        (0 = denied, 1 = granted)
//   op: [u8; 8]         (NUL-padded short tag)
//   obj: [u8; 48]       (NUL-padded path/tag, truncated)
//   errno: [u8; 8]      (NUL-padded tag, empty when granted)
//   reserved: [u8; 4]
pub const AUDIT_RECORD_SIZE: usize = 96;
pub const AUDIT_OP_MAX: usize = 8;
pub const AUDIT_OBJ_MAX: usize = 48;
pub const AUDIT_ERRNO_MAX: usize = 8;

// audit_open flags
pub const AUDIT_OPEN_FROM_START: u32 = 1 << 0;

// ---------------------------------------------------------------------------
// Credential snapshot (cred_get output, 96 bytes)
// ---------------------------------------------------------------------------
//   ruid, euid, suid: u32
//   rgid, egid, sgid: u32
//   ngroups: u32
//   groups[16]: u32
//   umask: u32
//   flags: u32          bit0 = system_write, bit1 = privilege_locked
//   reserved: u32
//   sandbox_flags: u32
//   reserved2: u32
pub const CRED_INFO_SIZE: usize = 112;
pub const CRED_FLAG_SYSTEM_WRITE: u32 = 1 << 0;
pub const CRED_FLAG_PRIVILEGE_LOCKED: u32 = 1 << 1;
