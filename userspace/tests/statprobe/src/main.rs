// statprobe — V2 文件身份/类型/flags 回归。
//
// 断言（全部走 libsystem 的 POSIX 表面，不直接碰内核 wire 格式）：
//   1. stat/fstat 的 st_ino 一致且非 0；
//   2. 硬链接 nlink 反映真实链接数；
//   3. lstat 不跟随符号链接、stat 跟随；
//   4. O_NOFOLLOW 对末段链接返回 ELOOP，O_DIRECTORY 对普通文件返回 ENOTDIR；
//   5. getdents 的 d_type 保留目录/普通文件/符号链接；
//   6. unlink 之后 fstat 仍可用（open-file 身份）。

use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::os::unix::io::AsRawFd;

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn check(cond: bool, what: &str) {
    if !cond {
        println!("FAIL: {}", what);
        std::process::exit(1);
    }
}

fn stat_of(path: &str, link: bool) -> libc::stat {
    let p = cstr(path);
    let mut st: libc::stat = unsafe { core::mem::zeroed() };
    let r = unsafe {
        if link {
            libc::lstat(p.as_ptr(), &mut st)
        } else {
            libc::stat(p.as_ptr(), &mut st)
        }
    };
    check(r == 0, &format!("stat {} failed: {}", path, std::io::Error::last_os_error()));
    st
}

fn main() {
    let dir = "/State/temp";
    fs::create_dir_all(dir).unwrap();
    let file = format!("{}/statprobe_a", dir);
    let link = format!("{}/statprobe_link", dir);
    let hard = format!("{}/statprobe_hard", dir);
    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&link);
    let _ = fs::remove_file(&hard);

    {
        let mut f = fs::File::create(&file).unwrap();
        f.write_all(b"statprobe data").unwrap();
    }

    // 1) stat/fstat 身份一致，且是普通文件。
    let st = stat_of(&file, false);
    check(libc::S_ISREG(st.st_mode), "stat type is not regular");
    check(st.st_ino != 0, "stat st_ino is zero");
    check(st.st_nlink == 1, "stat st_nlink != 1 for a fresh file");
    check(st.st_size == 14, "stat st_size wrong");

    let f = fs::File::open(&file).unwrap();
    let fd = f.as_raw_fd();
    let mut fst: libc::stat = unsafe { core::mem::zeroed() };
    check(unsafe { libc::fstat(fd, &mut fst) } == 0, "fstat failed");
    check(fst.st_ino == st.st_ino, "fstat st_ino != stat st_ino");
    check(libc::S_ISREG(fst.st_mode), "fstat type is not regular");

    // 2) 硬链接 nlink。
    let (pf, ph) = (cstr(&file), cstr(&hard));
    check(unsafe { libc::link(pf.as_ptr(), ph.as_ptr()) } == 0, "link failed");
    let st2 = stat_of(&file, false);
    check(st2.st_nlink == 2, "st_nlink != 2 after link");
    check(st2.st_ino == st.st_ino, "hardlink changed inode");

    // 3) 符号链接：lstat 看链接本身，stat 跟随。
    let (pl, pt) = (cstr(&link), cstr(&file));
    check(unsafe { libc::symlink(pt.as_ptr(), pl.as_ptr()) } == 0, "symlink failed");
    let lst = stat_of(&link, true);
    check(libc::S_ISLNK(lst.st_mode), "lstat type is not symlink");
    check(lst.st_ino != st.st_ino, "symlink shares target inode");
    let tst = stat_of(&link, false);
    check(libc::S_ISREG(tst.st_mode), "stat(symlink) did not follow");
    check(tst.st_ino == st.st_ino, "stat(symlink) inode != target inode");

    // 4) O_NOFOLLOW / O_DIRECTORY。
    let r = unsafe { libc::open(pl.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW) };
    check(r < 0, "O_NOFOLLOW opened a symlink");
    check(
        std::io::Error::last_os_error().raw_os_error() == Some(libc::ELOOP),
        "O_NOFOLLOW errno != ELOOP",
    );
    let r = unsafe { libc::open(pf.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY) };
    check(r < 0, "O_DIRECTORY opened a regular file");
    check(
        std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOTDIR),
        "O_DIRECTORY errno != ENOTDIR",
    );
    let pd = cstr(dir);
    let dfd = unsafe { libc::open(pd.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY) };
    check(dfd >= 0, "O_DIRECTORY failed on a directory");
    unsafe { libc::close(dfd) };

    // 5) getdents d_type。
    let dfd = unsafe { libc::open(pd.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY) };
    check(dfd >= 0, "open dir for getdents failed");
    let mut buf = [0u8; 4096];
    let mut seen_reg = false;
    let mut seen_lnk = false;
    loop {
        let n = unsafe { libc::getdents64(dfd, buf.as_mut_ptr() as *mut libc::dirent64, buf.len()) };
        check(n >= 0, "getdents64 failed");
        if n == 0 {
            break;
        }
        let mut off = 0usize;
        while off < n as usize {
            let d = unsafe { &*(buf.as_ptr().add(off) as *const libc::dirent64) };
            let name = unsafe { std::ffi::CStr::from_ptr(d.d_name.as_ptr()) }.to_string_lossy();
            if name == "statprobe_a" || name == "statprobe_hard" {
                check(d.d_type == libc::DT_REG, "regular file d_type != DT_REG");
                seen_reg = true;
            } else if name == "statprobe_link" {
                check(d.d_type == libc::DT_LNK, "symlink d_type != DT_LNK");
                seen_lnk = true;
            }
            if d.d_reclen == 0 {
                break;
            }
            off += d.d_reclen as usize;
        }
    }
    unsafe { libc::close(dfd) };
    check(seen_reg && seen_lnk, "getdents did not report both entries");

    // 5b) msync 按范围写回 MAP_SHARED 页；fsync 落盘。
    let msfile = format!("{}/statprobe_msync", dir);
    let _ = fs::remove_file(&msfile);
    fs::write(&msfile, vec![0u8; 8192]).unwrap();
    let mf = fs::OpenOptions::new().read(true).write(true).open(&msfile).unwrap();
    let mfd = mf.as_raw_fd();
    let mlen = 8192usize;
    let maddr = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            mlen,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            mfd,
            0,
        )
    };
    check(maddr != libc::MAP_FAILED, "mmap MAP_SHARED failed");
    unsafe {
        core::ptr::copy_nonoverlapping(b"MSYNC".as_ptr(), maddr as *mut u8, 5);
    }
    check(
        unsafe { libc::msync(maddr, 4096, 4) } == 0,
        "msync failed",
    );
    check(unsafe { libc::munmap(maddr, mlen) } == 0, "munmap failed");
    let after = fs::read(&msfile).unwrap();
    check(&after[..5] == b"MSYNC", "msync did not write back");
    check(unsafe { libc::fsync(mfd) } == 0, "fsync failed");
    drop(mf);
    let _ = fs::remove_file(&msfile);

    // 6) unlink 后 fstat 仍有效，ino 不变。
    check(unsafe { libc::unlink(pf.as_ptr()) } == 0, "unlink failed");
    let mut ust: libc::stat = unsafe { core::mem::zeroed() };
    check(unsafe { libc::fstat(fd, &mut ust) } == 0, "fstat after unlink failed");
    check(ust.st_ino == st.st_ino, "fstat after unlink changed inode");
    drop(f);

    let _ = fs::remove_file(&hard);
    let _ = fs::remove_file(&link);
    println!("statprobe: ALL GREEN");
}
