use super::{Errno, MAX_PATH};
use crate::sync::SpinLock;

#[derive(Clone, Copy)]
struct CwdData {
    buf: [u8; MAX_PATH],
    len: usize,
    inode: u64,
}

static CWD: SpinLock<CwdData> = SpinLock::new({
    let mut arr = [0u8; MAX_PATH];
    arr[0] = b'/';
    CwdData {
        buf: arr,
        len: 1,
        inode: 0,
    }
});

pub fn getcwd() -> crate::process::ProcCwd {
    let pid = crate::sched::current_pid();
    if pid != 0 {
        if let Some(cwd) = crate::process::with_process(pid, |p| p.cwd) {
            return cwd;
        }
    }
    let cwd = *CWD.lock();
    let mut proc_cwd = crate::process::ProcCwd::root();
    proc_cwd.set(&cwd.buf[..cwd.len]);
    proc_cwd.set_inode(cwd.inode);
    proc_cwd
}

pub fn chdir(path: &str) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    if !backend.exists(abs) {
        return Err(Errno::ENOENT);
    }
    if !backend.is_dir(abs) {
        return Err(Errno::ENOTDIR);
    }
    super::check_parent_search(abs)?;
    super::check_access(abs, crate::security::Access::Execute)?;
    let cwd_ino = backend.stat(abs)?.ino;

    let pid = crate::sched::current_pid();
    if pid != 0 {
        let set = crate::process::with_process(pid, |p| {
            p.cwd.set(&abs_buf[..len]);
            p.cwd.set_inode(cwd_ino);
        });
        if set.is_some() {
            return Ok(());
        }
    }
    let mut cwd = CWD.lock();
    cwd.buf[..len].copy_from_slice(&abs_buf[..len]);
    cwd.len = len;
    cwd.inode = cwd_ino;
    Ok(())
}

const SYMLINKS: &[(&[u8], &[u8])] = &[
    (b"/etc/passwd", b"/Config/accounts/passwd"),
    (b"/etc/group", b"/Config/accounts/group"),
    (b"/etc/shadow", b"/Config/accounts/shadow"),
    (b"/etc/gshadow", b"/Config/accounts/gshadow"),
    // shadow-utils 的账号文件锁（/etc/passwd.lock 等）与账号同目录
    (b"/etc/passwd.lock", b"/Config/accounts/passwd.lock"),
    (b"/etc/group.lock", b"/Config/accounts/group.lock"),
    (b"/etc/shadow.lock", b"/Config/accounts/shadow.lock"),
    (b"/etc/gshadow.lock", b"/Config/accounts/gshadow.lock"),
    (b"/etc/.pwd.lock", b"/Config/accounts/.pwd.lock"),
    (b"/etc/login.defs", b"/Config/login.defs"),
    (b"/etc/skel", b"/Home/skel"),
    (b"/etc/shells", b"/Config/shells"),
    (b"/etc/sudoers.d", b"/Config/sudoers.d"),
    (b"/etc/sudoers", b"/Config/sudoers"),
    (b"/etc/default/useradd", b"/Config/default/useradd"),
    (b"/etc", b"/Config"),
    (b"/var", b"/State"),
    (b"/tmp", b"/State/temp"),
    (b"/run", b"/State/Run"),
    (b"/lib", b"/System/lib"),
    (b"/lib64", b"/System/lib"),
    // POSIX/libc++ 的时区库按 /usr/share/zoneinfo 读 tzdata；FormaOS 的
    // 系统数据在 /System/share（没有 /System/usr 树），这里给该子树一条
    // 具体映射（必须排在 /usr 之前，SYMLINKS 首个匹配生效）。
    (b"/usr/share/zoneinfo", b"/System/share/zoneinfo"),
    (b"/usr/share/locale", b"/System/share/locale"),
    (b"/usr", b"/System/usr"),
    (b"/home", b"/Home"),
    (b"/mnt", b"/Volumes"),
    (b"/media", b"/Volumes"),
    (b"/opt", b"/Tools"),
];

fn symlink_resolve(buf: &mut [u8; MAX_PATH], len: usize) -> usize {
    for &(from, to) in SYMLINKS {
        let fl = from.len();
        if len < fl {
            continue;
        }
        if &buf[..fl] == from && (len == fl || buf[fl] == b'/') {
            let rest = len - fl;
            let new_len = to.len() + rest;
            if new_len > MAX_PATH {
                continue;
            }
            let mut tmp = [0u8; MAX_PATH];
            tmp[..to.len()].copy_from_slice(to);
            tmp[to.len()..new_len].copy_from_slice(&buf[fl..fl + rest]);
            buf[..new_len].copy_from_slice(&tmp[..new_len]);
            return new_len;
        }
    }
    len
}

/// Lexical-only normalization (join with cwd, collapse `.`/`..`) WITHOUT
/// following the final symlink. Used by readlink/readlinkat, which must operate
/// on the named link node itself rather than its target.
pub fn lexical_resolve_into(path: &str, out: &mut [u8; MAX_PATH]) -> Result<usize, Errno> {
    let cwd = getcwd();
    let base = if path.starts_with('/') { "/" } else { cwd.as_str() };
    let mut components = [(0usize, 0usize); MAX_PATH];
    let mut component_count = 0usize;
    for c in base.split('/').chain(path.split('/')) {
        if c.is_empty() || c == "." { continue; }
        if c == ".." {
            component_count = component_count.saturating_sub(1);
        } else {
            if component_count == MAX_PATH { return Err(Errno::ENAMETOOLONG); }
            components[component_count] = (c.as_ptr() as usize, c.len());
            component_count += 1;
        }
    }
    if component_count == 0 {
        out[0] = b'/';
        return Ok(1);
    }
    let mut pos = 0usize;
    for &(ptr, component_len) in &components[..component_count] {
        if pos >= MAX_PATH { return Err(Errno::ENAMETOOLONG); }
        out[pos] = b'/';
        pos += 1;
        let component = unsafe { core::slice::from_raw_parts(ptr as *const u8, component_len) };
        for &b in component {
            if pos >= MAX_PATH { return Err(Errno::ENAMETOOLONG); }
            out[pos] = b;
            pos += 1;
        }
    }
    Ok(pos)
}

pub fn resolve_into(path: &str, out: &mut [u8; MAX_PATH]) -> Result<usize, Errno> {
    let cwd = getcwd();
    let base = if path.starts_with('/') {
        "/"
    } else {
        cwd.as_str()
    };
    // Components borrow from `base` or `path`; tracking byte ranges keeps
    // normalization allocation-free on the syscall path.
    let mut components = [(0usize, 0usize); MAX_PATH];
    let mut component_count = 0usize;
    for c in base.split('/').chain(path.split('/')) {
        if c.is_empty() || c == "." {
            continue;
        }
        if c == ".." {
            component_count = component_count.saturating_sub(1);
        } else {
            if component_count == MAX_PATH {
                return Err(Errno::ENAMETOOLONG);
            }
            components[component_count] = (c.as_ptr() as usize, c.len());
            component_count += 1;
        }
    }
    if component_count == 0 {
        out[0] = b'/';
        return Ok(1);
    }
    let mut pos = 0usize;
    for &(ptr, component_len) in &components[..component_count] {
        if pos >= MAX_PATH {
            return Err(Errno::ENAMETOOLONG);
        }
        out[pos] = b'/';
        pos += 1;
        // The ranges come directly from the live `base`/`path` inputs.
        let component = unsafe { core::slice::from_raw_parts(ptr as *const u8, component_len) };
        for &b in component {
            if pos >= MAX_PATH {
                return Err(Errno::ENAMETOOLONG);
            }
            out[pos] = b;
            pos += 1;
        }
    }
    let len = symlink_resolve(out, pos);
    // All intermediate components must resolve to directories.  This keeps
    // `/regular-file/child` distinguishable from a missing path (ENOTDIR).
    let mut end = 1usize;
    while end < len {
        while end < len && out[end] != b'/' {
            end += 1;
        }
        if end == len {
            break;
        }
        let component = core::str::from_utf8(&out[..end]).map_err(|_| Errno::EINVAL)?;
        let backend = crate::fs_driver::FsBackend::for_path(component);
        // Service backends (/dev /sys) are leaf-mounted FsBackend roots:
        // a stat rpc here would collide with the syscall rpc below on
        // replay (two rpc call sites clobber LAST_HEAD, endless resubmit).
        // OP_OPEN/STAT on the service backend already validates existence.
        if backend.is_service() {
            end += 1;
            continue;
        }
        if !backend.stat(component)?.is_dir {
            return Err(Errno::ENOTDIR);
        }
        end += 1;
    }
    Ok(len)
}
