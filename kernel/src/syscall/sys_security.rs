//! Security syscalls: capability manipulation, sandbox tokens, audit access,
//! privilege drop, credential snapshot, and the kernel CSPRNG.
//!
//! These entry points deliberately live in one module so the security model
//! has a single review surface.  Existing IPC capability checks remain in
//! `sys_ipc.rs`; this module adds the management operations that were declared
//! in the ABI but previously returned ENOSYS.

use super::sys_ipc::{alloc_cap, cap_entry, set_cap_entry};
use super::{
    check_user_ptr, copy_to_user, current_proc_slot, fd_entry, set_fd_entry, EBADF, EFAULT,
    EINVAL, EMFILE, ENOMEM, ENOSYS, EPERM, ESRCH,
};
use crate::process::{self, CapEntry, CapObject};
use crate::security::{self, sandbox};
use abi::security as sb;
use alloc::vec::Vec;

/// Syscalls that can be affected by a sandbox policy.  The dispatcher uses
/// this to avoid taking the process-table lock on ordinary read/write paths.
pub(super) fn maybe_sensitive(nr: u64) -> bool {
    matches!(
        nr as u32,
        abi::SYS_EXECVE
            | abi::SYS_OPEN
            | abi::SYS_OPENAT
            | abi::SYS_CREAT
            | abi::SYS_MKDIR
            | abi::SYS_MKDIRAT
            | abi::SYS_RMDIR
            | abi::SYS_UNLINK
            | abi::SYS_UNLINKAT
            | abi::SYS_RENAME
            | abi::SYS_RENAMEAT
            | abi::SYS_CHMOD
            | abi::SYS_FCHMOD
            | abi::SYS_FCHMODAT
            | abi::SYS_CHOWN
            | abi::SYS_FCHOWN
            | abi::SYS_FCHOWNAT
            | abi::SYS_LCHOWN
            | abi::SYS_LINK
            | abi::SYS_SYMLINK
            | abi::SYS_MKNOD
            | abi::SYS_FTRUNCATE
            | abi::SYS_UTIMENSAT
            | abi::SYS_FUTIMENS
            | abi::SYS_RESIZE
            | abi::SYS_MMAP
            | abi::SYS_MPROTECT
            | abi::SYS_SOCKET
            | abi::SYS_CONNECT
            | abi::SYS_BIND
            | abi::SYS_LISTEN
            | abi::SYS_ACCEPT
            | abi::SYS_SEND
            | abi::SYS_RECV
            | abi::SYS_SENDTO
            | abi::SYS_RECVFROM
            | abi::SYS_SHUTDOWN
            | abi::SYS_GETSOCKNAME
            | abi::SYS_GETPEERNAME
            | abi::SYS_GETSOCKOPT
            | abi::SYS_SETSOCKOPT
            | abi::SYS_PTY_ALLOC
            | abi::SYS_PTY_OPEN_SLAVE
            | abi::SYS_PTY_QUERY
            | abi::SYS_FB_INFO
            | abi::SYS_FB_BLIT
            | abi::SYS_FB_TAKEOVER
            | abi::SYS_FB_RELEASE
            | abi::SYS_FB_SNAPSHOT
            | abi::SYS_FB_MAP
            | abi::SYS_FB_FLUSH
            | abi::SYS_FB_VBLANK
            | abi::SYS_FB_CURSOR
            | abi::SYS_FB_CURSOR_MOVE
            | abi::SYS_VOL_MOUNT
            | abi::SYS_VOL_UMOUNT
            | abi::SYS_VOL_SCAN
            | abi::SYS_FS_MKFS
            | abi::SYS_SNAP_CREATE
            | abi::SYS_SNAP_RESTORE
            | abi::SYS_SNAP_DELETE
            | abi::SYS_BLK_FLUSH
            | abi::SYS_RTLD_MAP_LIBRARY_PAGE
            | abi::SYS_RTLD_MAP_LIBRARY_PAGES
            | abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGE
            | abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGES
            | abi::SYS_POINTER_POLL
            | abi::SYS_CONSOLE_WRITE
            | abi::SYS_SYSTEM_WRITE
            | abi::SYS_REBOOT
            | abi::SYS_REBOOT_HARD
            | abi::SYS_UDRV_HID_READ
            | abi::SYS_UDRV_INPUT_INJECT
            | abi::SYS_UDRV_DBG_PRINT
            | abi::SYS_DEVMGR_DEVLIST
            | abi::SYS_DEVMGR_DRIVER_REGISTER
            | abi::SYS_DEVMGR_DRIVER_HEARTBEAT
            | abi::SYS_DEVMGR_DRIVER_UNREGISTER
            | abi::SYS_DEVMGR_EVENTS
            | abi::SYS_DEVMGR_HB_AGE
            | abi::SYS_DEVMGR_SET_STATE
            | abi::SYS_DEVMGR_SHM_CREATE
            | abi::SYS_DEVMGR_ATTACH
            | abi::SYS_DEVMGR_LOOKUP
            | abi::SYS_DEVMGR_SVC_REGISTER
            | abi::SYS_DEVMGR_SVC_QUERY
            | abi::SYS_KMOD_LOAD
            | abi::SYS_KMOD_UNLOAD
            | abi::SYS_KMOD_BIND
            | abi::SYS_KMOD_UNBIND
            | abi::SYS_KMOD_RESET
            | abi::SYS_CAP_GRANT
            | abi::SYS_CAP_TRANSFER
            | abi::SYS_PTRACE
            | abi::SYS_SETUID
            | abi::SYS_SETGID
            | abi::SYS_SETEUID
            | abi::SYS_SETEGID
            | abi::SYS_SETREUID
            | abi::SYS_SETREGID
            | abi::SYS_SETRESUID
            | abi::SYS_SETRESGID
            | abi::SYS_SETGROUPS
    )
}

fn is_fs_mutation(nr: u32) -> bool {
    matches!(
        nr,
        abi::SYS_CREAT
            | abi::SYS_MKDIR
            | abi::SYS_MKDIRAT
            | abi::SYS_RMDIR
            | abi::SYS_UNLINK
            | abi::SYS_UNLINKAT
            | abi::SYS_RENAME
            | abi::SYS_RENAMEAT
            | abi::SYS_CHMOD
            | abi::SYS_FCHMOD
            | abi::SYS_FCHMODAT
            | abi::SYS_CHOWN
            | abi::SYS_FCHOWN
            | abi::SYS_FCHOWNAT
            | abi::SYS_LCHOWN
            | abi::SYS_LINK
            | abi::SYS_SYMLINK
            | abi::SYS_MKNOD
            | abi::SYS_FTRUNCATE
            | abi::SYS_UTIMENSAT
            | abi::SYS_FUTIMENS
            | abi::SYS_RESIZE
            | abi::SYS_FS_MKFS
            | abi::SYS_VOL_MOUNT
            | abi::SYS_VOL_UMOUNT
            | abi::SYS_SNAP_CREATE
            | abi::SYS_SNAP_RESTORE
            | abi::SYS_SNAP_DELETE
            | abi::SYS_BLK_FLUSH
    )
}

fn is_net(nr: u32) -> bool {
    matches!(
        nr,
        abi::SYS_SOCKET
            | abi::SYS_CONNECT
            | abi::SYS_BIND
            | abi::SYS_LISTEN
            | abi::SYS_ACCEPT
            | abi::SYS_SEND
            | abi::SYS_RECV
            | abi::SYS_SENDTO
            | abi::SYS_RECVFROM
            | abi::SYS_SHUTDOWN
            | abi::SYS_GETSOCKNAME
            | abi::SYS_GETPEERNAME
            | abi::SYS_GETSOCKOPT
            | abi::SYS_SETSOCKOPT
    )
}

fn is_raw_io(nr: u32) -> bool {
    matches!(
        nr,
        abi::SYS_PTY_ALLOC
            | abi::SYS_PTY_OPEN_SLAVE
            | abi::SYS_FB_INFO
            | abi::SYS_FB_BLIT
            | abi::SYS_FB_TAKEOVER
            | abi::SYS_FB_RELEASE
            | abi::SYS_FB_SNAPSHOT
            | abi::SYS_FB_MAP
            | abi::SYS_FB_FLUSH
            | abi::SYS_FB_VBLANK
            | abi::SYS_FB_CURSOR
            | abi::SYS_FB_CURSOR_MOVE
            | abi::SYS_POINTER_POLL
            | abi::SYS_SESSION_LOCK
            | abi::SYS_UDRV_HID_READ
            | abi::SYS_UDRV_INPUT_INJECT
            | abi::SYS_UDRV_DBG_PRINT
            | abi::SYS_DEVMGR_DEVLIST
            | abi::SYS_DEVMGR_DRIVER_REGISTER
            | abi::SYS_DEVMGR_DRIVER_HEARTBEAT
            | abi::SYS_DEVMGR_DRIVER_UNREGISTER
            | abi::SYS_DEVMGR_EVENTS
            | abi::SYS_DEVMGR_HB_AGE
            | abi::SYS_DEVMGR_SET_STATE
            | abi::SYS_DEVMGR_SHM_CREATE
            | abi::SYS_DEVMGR_ATTACH
            | abi::SYS_DEVMGR_LOOKUP
            | abi::SYS_DEVMGR_SVC_REGISTER
            | abi::SYS_DEVMGR_SVC_QUERY
            | abi::SYS_VOL_MOUNT
            | abi::SYS_VOL_UMOUNT
            | abi::SYS_VOL_SCAN
            | abi::SYS_FS_MKFS
            | abi::SYS_SYSTEM_WRITE
            | abi::SYS_REBOOT
            | abi::SYS_REBOOT_HARD
    )
}

fn is_privilege_raising(nr: u32) -> bool {
    matches!(
        nr,
        abi::SYS_SETUID
            | abi::SYS_SETGID
            | abi::SYS_SETEUID
            | abi::SYS_SETEGID
            | abi::SYS_SETREUID
            | abi::SYS_SETREGID
            | abi::SYS_SETRESUID
            | abi::SYS_SETRESGID
            | abi::SYS_SETGROUPS
            | abi::SYS_CAP_GRANT
            | abi::SYS_CAP_TRANSFER
            | abi::SYS_KMOD_LOAD
            | abi::SYS_KMOD_UNLOAD
            | abi::SYS_KMOD_BIND
            | abi::SYS_KMOD_UNBIND
            | abi::SYS_KMOD_RESET
            | abi::SYS_SYSTEM_WRITE
            | abi::SYS_REBOOT
            | abi::SYS_REBOOT_HARD
            | abi::SYS_PTRACE
    )
}

/// Apply sandbox restrictions to a syscall.  `None` = allowed.
pub(super) fn gate(sb: u32, nr: u64, b: u64, c: u64) -> Option<i32> {
    let n = nr as u32;
    if sb & sb::SB_READONLY_FS != 0 && is_fs_mutation(n) {
        return Some(EPERM);
    }
    if sb & sb::SB_READONLY_FS != 0 && (n == abi::SYS_OPEN || n == abi::SYS_OPENAT) {
        let flags = if n == abi::SYS_OPEN { b as u32 } else { c as u32 };
        let writes = (flags & 0x3) != 0 || (flags & (0x40 | 0x200)) != 0;
        if writes {
            return Some(EPERM);
        }
    }
    if sb & sb::SB_NO_EXEC != 0 {
        if n == abi::SYS_EXECVE {
            return Some(EPERM);
        }
        if (n == abi::SYS_MMAP || n == abi::SYS_MPROTECT) && (c as u32) & 0x4 != 0 {
            return Some(EPERM);
        }
        if matches!(
            n,
            abi::SYS_RTLD_MAP_LIBRARY_PAGE
                | abi::SYS_RTLD_MAP_LIBRARY_PAGES
                | abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGE
                | abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGES
                | abi::SYS_RTLD_ENTER
        ) {
            return Some(EPERM);
        }
    }
    if sb & sb::SB_NO_NET != 0 && is_net(n) {
        return Some(EPERM);
    }
    if sb & sb::SB_NO_RAWIO != 0 && is_raw_io(n) {
        return Some(EPERM);
    }
    if sb & sb::SB_PRIVILEGE_LOCKED != 0 && is_privilege_raising(n) {
        return Some(EPERM);
    }
    None
}

fn cap_type(object: &CapObject) -> u32 {
    match object {
        CapObject::None => sb::CAP_TYPE_NONE,
        CapObject::PortSend(_) => sb::CAP_TYPE_PORT_SEND,
        CapObject::PortRecv(_) => sb::CAP_TYPE_PORT_RECV,
        CapObject::Signal(_) => sb::CAP_TYPE_SIGNAL,
        CapObject::ShmRegion(_) => sb::CAP_TYPE_SHM,
        CapObject::Mq(_) => sb::CAP_TYPE_MQ,
        CapObject::Namespace(_) => sb::CAP_TYPE_NS,
        CapObject::Sandbox(_) => sb::CAP_TYPE_SANDBOX,
        CapObject::File(_) => sb::CAP_TYPE_FILE,
        CapObject::PtyMaster(_) => sb::CAP_TYPE_PTY_MASTER,
        CapObject::PtySlave(_) => sb::CAP_TYPE_PTY_SLAVE,
        CapObject::TimerFd(_) => sb::CAP_TYPE_TIMERFD,
        CapObject::Socket(_) => sb::CAP_TYPE_SOCKET,
        CapObject::Stdin => sb::CAP_TYPE_STDIN,
        CapObject::Stdout => sb::CAP_TYPE_STDOUT,
        CapObject::Stderr => sb::CAP_TYPE_STDERR,
    }
}

fn write_cap_info(out_ptr: u64, ty: u32, rights: u32) -> i32 {
    if check_user_ptr(out_ptr, sb::CAP_INFO_SIZE as u64).is_err() {
        return EFAULT;
    }
    let mut out = [0u8; sb::CAP_INFO_SIZE];
    out[0..4].copy_from_slice(&ty.to_le_bytes());
    out[4..8].copy_from_slice(&rights.to_le_bytes());
    if copy_to_user(out_ptr, &out).is_err() {
        return EFAULT;
    }
    0
}

/// 855 — cap_query(fd, out): type/rights, without exposing object ids.
pub(super) fn sys_cap_query(cap_fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    write_cap_info(out_ptr, cap_type(&entry.object), entry.rights)
}

/// 851 — cap_restrict(fd, mask): drop rights.  Flags (CLOEXEC/NONBLOCK) are
/// preserved; unknown bits are rejected rather than silently ignored.
pub(super) fn sys_cap_restrict(cap_fd: u32, mask: u32) -> i32 {
    if mask & !(sb::CAP_ALL_RIGHTS | sb::CAP_FLAGS) != 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut entry = fd_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    let keep_flags = entry.rights & sb::CAP_FLAGS;
    let new_rights = (entry.rights & mask) | keep_flags;
    if new_rights == entry.rights {
        return 0;
    }
    entry.rights = new_rights;
    if !set_fd_entry(slot, cap_fd as usize, entry) {
        return ENOMEM;
    }
    crate::audit::record_class(
        sb::AUDIT_CAP,
        "cap_restrict",
        "",
        true,
        "",
    );
    0
}

/// 854 — cap_transfer(fd, pid, out_fd): install a duplicate of `fd` in another
/// process.  Requires CAP_TRANSFER; a non-root caller may only target a process
/// with the same effective uid.  The target must not have privilege_locked.
pub(super) fn sys_cap_grant(cap_fd: u32, pid: i32, out_ptr: u64) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    if pid <= 0 {
        return EINVAL;
    }
    if check_user_ptr(out_ptr, 4).is_err() {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    if !entry.has(sb::CAP_TRANSFER) {
        return EPERM;
    }
    let target_pid = pid as u32;
    if target_pid == crate::sched::current_pid() {
        return EINVAL;
    }

    let (target_slot, target_uid, target_nnp) = {
        let procs = process::table_locked();
        match procs.iter().position(|p| p.pid == target_pid && p.is_alive()) {
            Some(i) => (
                i,
                procs[i].creds.euid,
                procs[i].privilege_locked || procs[i].sandbox.has(sb::SB_PRIVILEGE_LOCKED),
            ),
            None => return ESRCH,
        }
    };
    let caller = security::current();
    if caller.euid != security::ROOT_UID && caller.euid != target_uid {
        return EPERM;
    }
    if target_nnp {
        return EPERM;
    }

    let new_cap = match alloc_cap(target_slot) {
        Some(c) => c,
        None => return EMFILE,
    };
    // Re-check after the allocation: the target may have exited in between.
    {
        let procs = process::table_locked();
        let Some(p) = procs.get(target_slot) else {
            return ESRCH;
        };
        if p.pid != target_pid || !p.is_alive() {
            return ESRCH;
        }
        if p.privilege_locked || p.sandbox.has(sb::SB_PRIVILEGE_LOCKED) {
            return EPERM;
        }
    }
    super::sys_io::cap_dup(&entry.object);
    set_cap_entry(
        target_slot,
        new_cap,
        CapEntry {
            object: entry.object.clone(),
            rights: entry.rights & !sb::CAP_CLOEXEC,
        },
    );
    if copy_to_user(out_ptr, &(new_cap as u32).to_le_bytes()).is_err() {
        super::sys_io::cap_close(&entry.object);
        set_cap_entry(target_slot, new_cap, CapEntry::free());
        return EFAULT;
    }
    crate::audit::record_class(
        sb::AUDIT_CAP,
        "cap_grant",
        "",
        true,
        "",
    );
    0
}

/// 853 — cap_revoke(fd): close every capability in the calling process that
/// refers to the same underlying object.  Cross-process revocation is
/// intentionally out of scope for v1.
pub(super) fn sys_cap_revoke(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, cap_fd as usize);
    if entry.is_free() {
        return EBADF;
    }
    let mut victims: Vec<u32> = Vec::new();
    {
        let procs = process::table_locked();
        for (fd, e) in procs[slot].caps.iter().enumerate() {
            if !e.is_free() && e.object == entry.object {
                if victims.try_reserve(1).is_err() {
                    return ENOMEM;
                }
                victims.push(fd as u32);
            }
        }
    }
    for fd in victims {
        let _ = super::sys_fs::sys_close(fd);
    }
    crate::audit::record_class(sb::AUDIT_CAP, "cap_revoke", "", true, "");
    0
}

// ---------------------------------------------------------------------------
// Sandbox tokens
// ---------------------------------------------------------------------------

/// 858 — sandbox_create(flags, max_fds) -> token fd.
pub(super) fn sys_sandbox_create(flags: u32, max_fds: u32) -> i32 {
    let policy = match sandbox::SandboxPolicy::sanitize(flags, max_fds) {
        Some(p) => p,
        None => return EINVAL,
    };
    let id = match sandbox::create(policy) {
        Some(id) => id,
        None => return ENOMEM,
    };
    let Some(slot) = current_proc_slot() else {
        sandbox::close(id);
        return ESRCH;
    };
    let cap = match alloc_cap(slot) {
        Some(c) => c,
        None => {
            sandbox::close(id);
            return EMFILE;
        }
    };
    set_cap_entry(
        slot,
        cap,
        CapEntry {
            object: CapObject::Sandbox(id),
            rights: sb::CAP_READ | sb::CAP_WRITE | sb::CAP_TRANSFER | sb::CAP_DUP,
        },
    );
    crate::audit::record_class(sb::AUDIT_SANDBOX, "sandbox", "create", true, "");
    cap as i32
}

/// 859 — sandbox_enter(token): apply a policy to the caller.  Monotonic.
pub(super) fn sys_sandbox_enter(cap_fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let id = match entry.object {
        CapObject::Sandbox(id) => id,
        _ => return EBADF,
    };
    if !entry.has(sb::CAP_READ) {
        return EPERM;
    }
    let Some(policy) = sandbox::get(id) else {
        return EBADF;
    };
    if !security::apply_sandbox(policy) {
        return ESRCH;
    }
    crate::audit::record_class(sb::AUDIT_SANDBOX, "sandbox", "enter", true, "");
    0
}

/// 860 — sandbox_set_policy(token, flags, max_fds): tighten a token.
pub(super) fn sys_sandbox_set_policy(cap_fd: u32, flags: u32, max_fds: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let id = match entry.object {
        CapObject::Sandbox(id) => id,
        _ => return EBADF,
    };
    if !entry.has(sb::CAP_WRITE) {
        return EPERM;
    }
    match sandbox::tighten(id, flags, max_fds) {
        Some(_) => {
            crate::audit::record_class(sb::AUDIT_SANDBOX, "sandbox", "setopt", true, "");
            0
        }
        None => EINVAL,
    }
}

fn write_sandbox_info(out_ptr: u64, policy: sandbox::SandboxPolicy) -> i32 {
    if check_user_ptr(out_ptr, sb::SANDBOX_INFO_SIZE as u64).is_err() {
        return EFAULT;
    }
    let mut out = [0u8; sb::SANDBOX_INFO_SIZE];
    out[0..4].copy_from_slice(&policy.flags.to_le_bytes());
    out[4..8].copy_from_slice(&policy.max_fds.to_le_bytes());
    out[8..12].copy_from_slice(&(policy.applied as u32).to_le_bytes());
    if copy_to_user(out_ptr, &out).is_err() {
        return EFAULT;
    }
    0
}

/// 861 — sandbox_query_policy(token, out).  `cap_fd == u32::MAX` queries the
/// caller's installed policy (useful after sandbox_enter).
pub(super) fn sys_sandbox_query(cap_fd: u32, out_ptr: u64) -> i32 {
    if cap_fd == u32::MAX {
        return write_sandbox_info(out_ptr, security::current_sandbox());
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = cap_entry(slot, cap_fd as usize);
    let id = match entry.object {
        CapObject::Sandbox(id) => id,
        _ => return EBADF,
    };
    if !entry.has(sb::CAP_READ) {
        return EPERM;
    }
    match sandbox::get(id) {
        Some(p) => write_sandbox_info(out_ptr, p),
        None => EBADF,
    }
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

/// 862 — audit_open(flags): reset the caller's audit cursor.
pub(super) fn sys_audit_open(flags: u32) -> i32 {
    if !security::current().is_root() {
        return EPERM;
    }
    if flags & !sb::AUDIT_OPEN_FROM_START != 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cursor = if flags & sb::AUDIT_OPEN_FROM_START != 0 {
        1
    } else {
        crate::audit::next_seq()
    };
    process::table_locked()[slot].audit_cursor = cursor;
    0
}

/// 863 — audit_read(buf, len): read packed audit records from the caller's
/// cursor.  Returns bytes written (a multiple of AUDIT_RECORD_SIZE).
pub(super) fn sys_audit_read(buf_ptr: u64, len: u32) -> i32 {
    if !security::current().is_root() {
        return EPERM;
    }
    if len == 0 {
        return 0;
    }
    if check_user_ptr(buf_ptr, len as u64).is_err() {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let cursor = process::table_locked()[slot].audit_cursor;
    if cursor == 0 {
        return EINVAL;
    }
    const CHUNK: usize = 4096;
    let want = (len as usize).min(CHUNK);
    let max_records = want / sb::AUDIT_RECORD_SIZE;
    if max_records == 0 {
        return 0;
    }
    let mut buf = [0u8; CHUNK];
    let (bytes, new_cursor) =
        crate::audit::read_since(cursor, &mut buf[..max_records * sb::AUDIT_RECORD_SIZE]);
    if bytes == 0 {
        return 0;
    }
    if copy_to_user(buf_ptr, &buf[..bytes]).is_err() {
        return EFAULT;
    }
    process::table_locked()[slot].audit_cursor = new_cursor;
    bytes as i32
}

/// 864 — audit_set_filter(mask): select which audit classes are recorded.
pub(super) fn sys_audit_set_filter(mask: u32) -> i32 {
    if !security::current().is_root() {
        return EPERM;
    }
    crate::audit::set_filter(mask & sb::AUDIT_ALL);
    0
}

// ---------------------------------------------------------------------------
// Credentials
// ---------------------------------------------------------------------------

/// 870 — privilege_drop(flags): irreversible.  Drops effective/saved ids to
/// the real ids, clears system_write, and enables privilege_locked.
pub(super) fn sys_privilege_drop(flags: u32) -> i32 {
    if flags & !sb::PRIV_DROP_ALLOWED != 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    let p = &mut procs[slot];
    // Never regain root: choose the less-privileged of the effective and real
    // ids, then make the whole triplet equal to it.  A setuid-root process
    // (ruid=1000, euid=0) therefore drops to 1000, and a daemon that only
    // dropped euid (ruid=0, euid=1000) also stays at 1000.
    let target_uid = if p.creds.euid != security::ROOT_UID {
        p.creds.euid
    } else {
        p.creds.ruid
    };
    let target_gid = if p.creds.egid != security::ROOT_GID {
        p.creds.egid
    } else {
        p.creds.rgid
    };
    p.creds.ruid = target_uid;
    p.creds.euid = target_uid;
    p.creds.suid = target_uid;
    p.creds.rgid = target_gid;
    p.creds.egid = target_gid;
    p.creds.sgid = target_gid;
    p.creds.system_write = false;
    p.creds.sync_caps();
    crate::percpu::refresh_creds_for(p.pid, p.creds);
    if flags & sb::PRIV_DROP_GROUPS != 0 {
        p.creds.groups = [0; security::NGROUPS_MAX];
    }
    p.privilege_locked = true;
    drop(procs);
    crate::audit::record_class(sb::AUDIT_CRED, "privdrop", "", true, "");
    0
}

/// 865 — cred_get(out): packed credential snapshot (see abi/security.rs).
pub(super) fn sys_cred_get(out_ptr: u64) -> i32 {
    if check_user_ptr(out_ptr, sb::CRED_INFO_SIZE as u64).is_err() {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let (creds, nnp, sflags) = {
        let procs = process::table_locked();
        let p = &procs[slot];
        (p.creds, p.privilege_locked, p.sandbox.flags)
    };
    let mut out = [0u8; sb::CRED_INFO_SIZE];
    out[0..4].copy_from_slice(&creds.ruid.to_le_bytes());
    out[4..8].copy_from_slice(&creds.euid.to_le_bytes());
    out[8..12].copy_from_slice(&creds.suid.to_le_bytes());
    out[12..16].copy_from_slice(&(creds.rgid as u32).to_le_bytes());
    out[16..20].copy_from_slice(&(creds.egid as u32).to_le_bytes());
    out[20..24].copy_from_slice(&(creds.sgid as u32).to_le_bytes());
    let mut n = 0usize;
    for &g in creds.groups.iter() {
        if g != 0 {
            out[28 + n * 4..32 + n * 4].copy_from_slice(&(g as u32).to_le_bytes());
            n += 1;
        }
    }
    out[24..28].copy_from_slice(&(n as u32).to_le_bytes());
    out[92..96].copy_from_slice(&(creds.umask as u32).to_le_bytes());
    let mut flags = 0u32;
    if creds.system_write {
        flags |= sb::CRED_FLAG_SYSTEM_WRITE;
    }
    if nnp {
        flags |= sb::CRED_FLAG_PRIVILEGE_LOCKED;
    }
    out[96..100].copy_from_slice(&flags.to_le_bytes());
    out[104..108].copy_from_slice(&sflags.to_le_bytes());
    if copy_to_user(out_ptr, &out).is_err() {
        return EFAULT;
    }
    0
}

// ---------------------------------------------------------------------------
// CSPRNG
// ---------------------------------------------------------------------------

/// 563 — getrandom(buf, len, flags).  Backed by the kernel ChaCha20 stream.
pub(super) fn sys_getrandom(buf_ptr: u64, len: u32, flags: u32) -> i32 {
    // GRND_NONBLOCK=1, GRND_RANDOM=2, GRND_INSECURE=4.  The kernel stream is
    // always ready, so NONBLOCK/RANDOM only restrict the accepted flag set.
    if flags & !0x7 != 0 {
        return EINVAL;
    }
    if len == 0 {
        return 0;
    }
    if len > 16 * 1024 * 1024 {
        return EINVAL;
    }
    if check_user_ptr(buf_ptr, len as u64).is_err() {
        return EFAULT;
    }
    let mut done = 0usize;
    let mut chunk = [0u8; 4096];
    while done < len as usize {
        let n = (len as usize - done).min(chunk.len());
        if !crate::entropy::fill(&mut chunk[..n]) {
            return ENOSYS;
        }
        if copy_to_user(buf_ptr + done as u64, &chunk[..n]).is_err() {
            return EFAULT;
        }
        done += n;
    }
    done as i32
}
