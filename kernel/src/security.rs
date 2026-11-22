//! Security primitives: Unix credentials/DAC, monotonic sandboxes, and
//! no-new-privileges state.
//!
//! Identity is the classic Unix triplet (ruid/euid/suid + rgid/egid/sgid)
//! plus a supplementary-group list; the rule set follows POSIX.1-2017.
//! Device and SHM objects stay creator-full-power by design -- file DAC
//! governs persistent objects only.

#[path = "security/sandbox.rs"]
pub mod sandbox;

pub use sandbox::SandboxPolicy;
use abi::security as sb;

pub const ROOT_UID: u32 = 0;
pub const ROOT_GID: u16 = 0;
pub const USER_UID: u32 = 1000;
pub const USER_GID: u16 = 1000;

/// NGROUPS_MAX: fixed-size supplementary-group slots inside `Credentials`.
pub const NGROUPS_MAX: usize = 16;

pub const S_IRUSR: u16 = 0o400;
pub const S_IWUSR: u16 = 0o200;
pub const S_IXUSR: u16 = 0o100;
pub const S_IRGRP: u16 = 0o040;
pub const S_IWGRP: u16 = 0o020;
pub const S_IXGRP: u16 = 0o010;
pub const S_IROTH: u16 = 0o004;
pub const S_IWOTH: u16 = 0o002;
pub const S_IXOTH: u16 = 0o001;

/// Setuid/setgid/sticky mode bits (upper permissions beyond rwx).
pub const S_ISUID: u16 = 0o4000;
pub const S_ISGID: u16 = 0o2000;
pub const S_ISVTX: u16 = 0o1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub ruid: u32,
    pub euid: u32,
    pub suid: u32,
    pub rgid: u16,
    pub egid: u16,
    pub sgid: u16,
    /// Supplementary groups; slot value 0 is unused (gid 0 never needs a
    /// supplementary entry: euid==0 already grants everything).
    pub groups: [u16; NGROUPS_MAX],
    pub umask: u16,
    /// 显式维护能力（V9 能力优先）：DAC 覆盖等判定先看这里，而不是
    /// 直接看 euid==0。root 默认持有全部能力；降权时同步清零。
    pub caps: u32,
    /// Explicit maintenance capability required to modify `/System`.
    pub system_write: bool,
}

/// 能力位（V9）。当前只覆盖 DAC 覆盖/只读搜索；保留高位给后续扩展。
pub const CAP_DAC_OVERRIDE: u32 = 1 << 0;
pub const CAP_DAC_READ_SEARCH: u32 = 1 << 1;
pub const CAP_SYS_ADMIN: u32 = 1 << 2;
pub const CAP_ALL: u32 = CAP_DAC_OVERRIDE | CAP_DAC_READ_SEARCH | CAP_SYS_ADMIN;

impl Credentials {
    pub const fn root() -> Self {
        Self {
            ruid: ROOT_UID,
            euid: ROOT_UID,
            suid: ROOT_UID,
            rgid: ROOT_GID,
            egid: ROOT_GID,
            sgid: ROOT_GID,
            groups: [0; NGROUPS_MAX],
            umask: 0o022,
            caps: CAP_ALL,
            system_write: false,
        }
    }
    pub const fn user() -> Self {
        Self {
            ruid: USER_UID,
            euid: USER_UID,
            suid: USER_UID,
            rgid: USER_GID,
            egid: USER_GID,
            sgid: USER_GID,
            groups: [0; NGROUPS_MAX],
            umask: 0o022,
            caps: 0,
            system_write: false,
        }
    }
    /// 能力判定（V9）：先于 uid 的 DAC 覆盖依据。
    pub const fn has_cap(self, cap: u32) -> bool {
        self.caps & cap == cap
    }
    /// 降权/提权后同步能力集：root 持有全部，非 root 清零。
    pub fn sync_caps(&mut self) {
        self.caps = if self.euid == ROOT_UID { CAP_ALL } else { 0 };
    }
    /// Privilege question is always answered by the effective UID.
    pub const fn is_root(self) -> bool {
        self.euid == ROOT_UID
    }
    /// POSIX access(2) identity: real uid/gid, effective ids are ignored.
    pub const fn as_real(mut self) -> Self {
        self.euid = self.ruid;
        self.egid = self.rgid;
        self
    }
    pub const fn can_write_system(self) -> bool {
        self.is_root() && self.system_write
    }
    /// Supplementary-group membership: effective gid or any occupied slot.
    pub const fn in_group(self, gid: u16) -> bool {
        if self.egid == gid {
            return true;
        }
        let mut i = 0;
        while i < NGROUPS_MAX {
            if self.groups[i] == gid && gid != 0 {
                return true;
            }
            i += 1;
        }
        false
    }
    /// Install an identity wholesale (exec of a non-setuid image keeps the
    /// triplet; login-style transitions replace it).
    pub fn set_identity(&mut self, uid: u32, gid: u16) {
        self.ruid = uid;
        self.euid = uid;
        self.suid = uid;
        self.rgid = gid;
        self.egid = gid;
        self.sgid = gid;
        self.groups = [0; NGROUPS_MAX];
        self.sync_caps();
    }

    // ------------------------------------------------------------------
    // setuid-family semantics (POSIX.1-2017 rule set).
    //
    // All return false (caller maps to EPERM) when the transition is not
    // permitted; a permitted transition is applied in place.
    // ------------------------------------------------------------------

    /// setuid(2): privileged sets all three; unprivileged may only move the
    /// effective uid to the real or saved uid.
    pub fn setuid(&mut self, uid: u32) -> bool {
        if self.is_root() {
            self.ruid = uid;
            self.euid = uid;
            self.suid = uid;
            self.sync_caps();
            true
        } else if uid == self.ruid || uid == self.suid {
            self.euid = uid;
            self.sync_caps();
            true
        } else {
            false
        }
    }

    /// setgid(2): privileged sets all three; unprivileged may only move the
    /// effective gid to the real or saved gid.
    pub fn setgid(&mut self, gid: u16) -> bool {
        if self.is_root() {
            self.rgid = gid;
            self.egid = gid;
            self.sgid = gid;
            true
        } else if gid == self.rgid || gid == self.sgid {
            self.egid = gid;
            true
        } else {
            false
        }
    }

    /// seteuid(2): privileged sets effective; unprivileged may only move the
    /// effective uid within {ruid, suid}.
    pub fn seteuid(&mut self, uid: u32) -> bool {
        if self.is_root() {
            self.euid = uid;
            self.sync_caps();
            true
        } else if uid == self.ruid || uid == self.suid {
            self.euid = uid;
            self.sync_caps();
            true
        } else {
            false
        }
    }

    /// setegid(2): symmetric to seteuid.
    pub fn setegid(&mut self, gid: u16) -> bool {
        if self.is_root() {
            self.egid = gid;
            true
        } else if gid == self.rgid || gid == self.sgid {
            self.egid = gid;
            true
        } else {
            false
        }
    }

    /// setreuid(2).  `None` means "leave unchanged" (the -1 argument).
    /// Privileged: arbitrary values, saved uid untouched.
    /// Unprivileged: each new value must come from {ruid, euid, suid}; when
    /// the effective uid changes, the saved uid follows the new effective
    /// (the classic swap-then-restore pattern stays available).
    pub fn setreuid(&mut self, ruid: Option<u32>, euid: Option<u32>) -> bool {
        let old_r = self.ruid;
        let old_e = self.euid;
        let new_r = ruid.unwrap_or(old_r);
        let new_e = euid.unwrap_or(old_e);
        let in_set = |v: u32| v == old_r || v == old_e || v == self.suid;
        if !self.is_root() && (!in_set(new_r) || !in_set(new_e)) {
            return false;
        }
        if self.is_root() {
            self.ruid = new_r;
            self.euid = new_e;
        } else {
            self.ruid = new_r;
            if new_e != old_e {
                self.euid = new_e;
                self.suid = new_e;
            }
        }
        self.sync_caps();
        true
    }

    /// setregid(2): symmetric to setreuid.
    pub fn setregid(&mut self, rgid: Option<u16>, egid: Option<u16>) -> bool {
        let old_r = self.rgid;
        let old_e = self.egid;
        let new_r = rgid.unwrap_or(old_r);
        let new_e = egid.unwrap_or(old_e);
        let in_set = |v: u16| v == old_r || v == old_e || v == self.sgid;
        if !self.is_root() && (!in_set(new_r) || !in_set(new_e)) {
            return false;
        }
        if self.is_root() {
            self.rgid = new_r;
            self.egid = new_e;
        } else {
            self.rgid = new_r;
            if new_e != old_e {
                self.egid = new_e;
                self.sgid = new_e;
            }
        }
        true
    }

    /// setresuid(2).  `None` means "leave unchanged" (-1).
    /// Privileged: arbitrary.  Unprivileged: every requested value must be
    /// one of the current {r, e, s}.
    pub fn setresuid(
        &mut self,
        ruid: Option<u32>,
        euid: Option<u32>,
        suid: Option<u32>,
    ) -> bool {
        if !self.is_root() {
            let ok = |v: Option<u32>| match v {
                None => true,
                Some(v) => v == self.ruid || v == self.euid || v == self.suid,
            };
            if !ok(ruid) || !ok(euid) || !ok(suid) {
                return false;
            }
        }
        if let Some(v) = ruid {
            self.ruid = v;
        }
        if let Some(v) = euid {
            self.euid = v;
        }
        if let Some(v) = suid {
            self.suid = v;
        }
        self.sync_caps();
        true
    }

    /// setresgid(2): symmetric to setresuid.
    pub fn setresgid(
        &mut self,
        rgid: Option<u16>,
        egid: Option<u16>,
        sgid: Option<u16>,
    ) -> bool {
        if !self.is_root() {
            let ok = |v: Option<u16>| match v {
                None => true,
                Some(v) => v == self.rgid || v == self.egid || v == self.sgid,
            };
            if !ok(rgid) || !ok(egid) || !ok(sgid) {
                return false;
            }
        }
        if let Some(v) = rgid {
            self.rgid = v;
        }
        if let Some(v) = egid {
            self.egid = v;
        }
        if let Some(v) = sgid {
            self.sgid = v;
        }
        true
    }
}

#[derive(Clone, Copy)]
pub enum Access {
    Read,
    Write,
    Execute,
}

/// Discretionary check: owner by euid, group by egid or supplementary
/// membership, then the other bits.  Root bypasses file DAC entirely.
pub fn allows(creds: Credentials, owner: u32, group: u16, mode: u16, access: Access) -> bool {
    // V9：能力判定优先于 euid==0。root 默认持 CAP_ALL，行为与旧实现一致；
    // 显式降权（caps=0）后即使 euid 被改回 0 也不获得 DAC 覆盖。
    if creds.has_cap(CAP_DAC_OVERRIDE) {
        if matches!(access, Access::Execute) {
            return mode & (S_IXUSR | S_IXGRP | S_IXOTH) != 0;
        }
        return true;
    }
    if creds.has_cap(CAP_DAC_READ_SEARCH) && matches!(access, Access::Read) {
        return true;
    }
    let (owner_bit, group_bit, other_bit) = match access {
        Access::Read => (S_IRUSR, S_IRGRP, S_IROTH),
        Access::Write => (S_IWUSR, S_IWGRP, S_IWOTH),
        Access::Execute => (S_IXUSR, S_IXGRP, S_IXOTH),
    };
    let bit = if creds.euid == owner {
        owner_bit
    } else if creds.in_group(group) {
        group_bit
    } else {
        other_bit
    };
    mode & bit != 0
}

pub fn current() -> Credentials {
    // V8：快路径走 per-CPU 凭据缓存；仅缓存未命中（pid 0 / 切换窗口）时取
    // 单进程槽。DAC 检查是 open/read/write 的最热路径。
    if let Some(creds) = crate::percpu::current_creds() {
        return creds;
    }
    let pid = crate::sched::current_pid();
    crate::process::with_process(pid, |p| p.creds).unwrap_or_else(Credentials::root)
}

// ---------------------------------------------------------------------------
// Sandbox / no-new-privileges queries
// ---------------------------------------------------------------------------

/// Policy currently installed on the calling process.  A missing process is
/// treated as fully restricted (fail closed) for security decisions.
pub fn current_sandbox() -> SandboxPolicy {
    let pid = crate::sched::current_pid();
    crate::process::with_process(pid, |p| p.sandbox).unwrap_or(SandboxPolicy {
        flags: sb::SB_ALL,
        max_fds: 1,
        applied: true,
    })
}

pub fn sandbox_flags() -> u32 {
    current_sandbox().flags
}

pub fn sandbox_denied(flag: u32) -> bool {
    sandbox_flags() & flag != 0
}

pub fn privilege_locked() -> bool {
    let pid = crate::sched::current_pid();
    crate::process::with_process(pid, |p| p.privilege_locked).unwrap_or(true)
}

/// Apply a token policy to the calling process.  Only tightening is possible.
pub fn apply_sandbox(policy: SandboxPolicy) -> bool {
    let pid = crate::sched::current_pid();
    crate::process::with_process(pid, |proc| {
        proc.sandbox.tighten(&policy);
        if policy.has(sb::SB_PRIVILEGE_LOCKED) {
            proc.privilege_locked = true;
        }
        true
    })
    .unwrap_or(false)
}
