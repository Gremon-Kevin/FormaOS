//! Minimal discretionary-access-control primitives.

pub const ROOT_UID: u32 = 0;
pub const ROOT_GID: u16 = 0;
pub const USER_UID: u32 = 1000;
pub const USER_GID: u16 = 1000;

pub const S_IRUSR: u16 = 0o400;
pub const S_IWUSR: u16 = 0o200;
pub const S_IXUSR: u16 = 0o100;
pub const S_IRGRP: u16 = 0o040;
pub const S_IWGRP: u16 = 0o020;
pub const S_IXGRP: u16 = 0o010;
pub const S_IROTH: u16 = 0o004;
pub const S_IWOTH: u16 = 0o002;
pub const S_IXOTH: u16 = 0o001;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub uid: u32,
    pub gid: u16,
    pub umask: u16,
    /// Explicit maintenance capability required to modify `/System`.
    pub system_write: bool,
}

impl Credentials {
    pub const fn root() -> Self {
        Self {
            uid: ROOT_UID,
            gid: ROOT_GID,
            umask: 0o022,
            system_write: false,
        }
    }
    pub const fn user() -> Self {
        Self {
            uid: USER_UID,
            gid: USER_GID,
            umask: 0o022,
            system_write: false,
        }
    }
    pub const fn is_root(self) -> bool {
        self.uid == ROOT_UID
    }
    pub const fn can_write_system(self) -> bool {
        self.is_root() && self.system_write
    }
}

#[derive(Clone, Copy)]
pub enum Access {
    Read,
    Write,
    Execute,
}

pub fn allows(creds: Credentials, owner: u32, group: u16, mode: u16, access: Access) -> bool {
    if creds.is_root() {
        return true;
    }
    let (owner_bit, group_bit, other_bit) = match access {
        Access::Read => (S_IRUSR, S_IRGRP, S_IROTH),
        Access::Write => (S_IWUSR, S_IWGRP, S_IWOTH),
        Access::Execute => (S_IXUSR, S_IXGRP, S_IXOTH),
    };
    let bit = if creds.uid == owner {
        owner_bit
    } else if creds.gid == group {
        group_bit
    } else {
        other_bit
    };
    mode & bit != 0
}

pub fn default_file_mode(umask: u16) -> u16 {
    0o666 & !umask
}
pub fn default_dir_mode(umask: u16) -> u16 {
    0o777 & !umask
}

pub fn current() -> Credentials {
    let pid = crate::sched::current_pid();
    crate::process::table_locked()
        .iter()
        .find(|p| p.pid == pid)
        .map(|p| p.creds)
        .unwrap_or(Credentials::root())
}
