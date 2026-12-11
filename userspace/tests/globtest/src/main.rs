// globtest — FormaOS C 运行时 P3 回归：glob/fnmatch/basename/dirname + C locale 兼容层。
//
// 断言全部走 libsystem.so 导出的 C 符号：FreeBSD libc/gen 的 glob/fnmatch/
// basename/dirname、自写 C-locale 层的 wctype/mbrtowc/strcoll、以及
// reallocarray/getlogin。失败打印 FAIL 行并以非零码退出。
#![feature(restricted_std)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

#[repr(C)]
struct GlobT {
    gl_pathc: usize,
    gl_matchc: usize,
    gl_offs: usize,
    gl_flags: c_int,
    gl_pathv: *mut *mut c_char,
    gl_errfunc: *const c_void,
    gl_errblk: *mut c_void,
    gl_closedir: *const c_void,
    gl_readdir: *const c_void,
    gl_opendir: *const c_void,
    gl_lstat: *const c_void,
    gl_stat: *const c_void,
}

extern "C" {
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
    fn mkdir(path: *const c_char, mode: u32) -> c_int;
    fn rmdir(path: *const c_char) -> c_int;
    fn unlink(path: *const c_char) -> c_int;

    fn glob(pattern: *const c_char, flags: c_int, errfunc: *const c_void, pglob: *mut GlobT) -> c_int;
    fn globfree(pglob: *mut GlobT);
    fn fnmatch(pattern: *const c_char, name: *const c_char, flags: c_int) -> c_int;
    fn basename(path: *mut c_char) -> *mut c_char;
    fn dirname(path: *mut c_char) -> *mut c_char;

    fn wctype(name: *const c_char) -> u64;
    fn iswctype(wc: u32, desc: u64) -> c_int;
    fn iswalpha(wc: u32) -> c_int;
    fn iswdigit(wc: u32) -> c_int;
    fn iswspace(wc: u32) -> c_int;
    fn iswprint(wc: u32) -> c_int;
    fn towupper(wc: u32) -> u32;
    fn towlower(wc: u32) -> u32;
    fn mbrtowc(pwc: *mut u32, s: *const c_char, n: usize, ps: *mut c_void) -> usize;
    fn wcrtomb(s: *mut c_char, wc: u32, ps: *mut c_void) -> usize;
    fn mbsinit(ps: *const c_void) -> c_int;
    fn strcoll(a: *const c_char, b: *const c_char) -> c_int;

    fn reallocarray(ptr: *mut c_void, nmemb: usize, size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
    fn getlogin() -> *mut c_char;

    fn fopen(path: *const c_char, mode: *const c_char) -> *mut c_void;
    fn fclose(fp: *mut c_void) -> c_int;
}

const GLOB_MARK: c_int = 0x0008;
const GLOB_NOCHECK: c_int = 0x0010;
const GLOB_NOSORT: c_int = 0x0020;
const GLOB_NOMATCH: c_int = -3;

const FNM_NOMATCH: c_int = 1;
const FNM_PATHNAME: c_int = 0x02;
const FNM_PERIOD: c_int = 0x04;
const FNM_CASEFOLD: c_int = 0x10;

static mut FAILURES: u32 = 0;

fn c_write(fd: c_int, data: &[u8]) {
    unsafe {
        let _ = write(fd, data.as_ptr() as *const c_void, data.len());
    }
}

fn fail(what: &str, expected: &str, got: &str) {
    unsafe { FAILURES += 1 };
    let msg = format!("FAIL {}: expected {:?} got {:?}\n", what, expected, got);
    c_write(2, msg.as_bytes());
}

fn check(what: &str, expected: &str, got: &str) {
    if expected != got {
        fail(what, expected, got);
    }
}

fn check_i64(what: &str, expected: i64, got: i64) {
    if expected != got {
        fail(what, &expected.to_string(), &got.to_string());
    }
}

fn touch(path: &str) {
    let c = CString::new(path).unwrap();
    unsafe {
        let fp = fopen(c.as_ptr(), CString::new("w").unwrap().as_ptr());
        if !fp.is_null() {
            fclose(fp);
        }
    }
}

fn remove(path: &str) {
    let c = CString::new(path).unwrap();
    unsafe {
        let _ = unlink(c.as_ptr());
    }
}

fn glob_run(pattern: &str, flags: c_int) -> (c_int, Vec<String>) {
    let c = CString::new(pattern).unwrap();
    let mut g: GlobT = unsafe { std::mem::zeroed() };
    let rc = unsafe { glob(c.as_ptr(), flags, ptr::null(), &mut g) };
    let mut out = Vec::new();
    if rc == 0 {
        for i in 0..g.gl_pathc {
            let p = unsafe { *g.gl_pathv.add(i) };
            if !p.is_null() {
                out.push(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
            }
        }
    }
    unsafe { globfree(&mut g) };
    (rc, out)
}

fn glob_basics() {
    // 准备：/tmp/globtest_{a,b}.txt、/tmp/globtest_c.log、/tmp/globtest_dir/
    for f in ["/tmp/globtest_a.txt", "/tmp/globtest_b.txt", "/tmp/globtest_c.log"] {
        touch(f);
    }
    let dir = CString::new("/tmp/globtest_dir").unwrap();
    unsafe {
        let _ = mkdir(dir.as_ptr(), 0o755);
    }

    let (rc, paths) = glob_run("/tmp/globtest_?.txt", 0);
    check_i64("glob ?.txt returns 0", 0, rc as i64);
    check_i64("glob ?.txt count", 2, paths.len() as i64);
    check("glob ?.txt sorted[0]", "/tmp/globtest_a.txt", paths.first().map(|s| s.as_str()).unwrap_or(""));
    check("glob ?.txt sorted[1]", "/tmp/globtest_b.txt", paths.get(1).map(|s| s.as_str()).unwrap_or(""));

    let (rc, paths) = glob_run("/tmp/globtest_*.txt", GLOB_NOSORT);
    check_i64("glob *.txt returns 0", 0, rc as i64);
    check_i64("glob *.txt count", 2, paths.len() as i64);

    let (rc, paths) = glob_run("/tmp/globtest_[ab].*", 0);
    check_i64("glob [ab].* returns 0", 0, rc as i64);
    check_i64("glob [ab].* count", 2, paths.len() as i64);

    let (rc, paths) = glob_run("/tmp/globtest_[!a]*.txt", 0);
    check_i64("glob [!a]*.txt rc", 0, rc as i64);
    check_i64("glob [!a]*.txt count", 1, paths.len() as i64);
    check("glob [!a]*.txt", "/tmp/globtest_b.txt", paths.first().map(|s| s.as_str()).unwrap_or(""));

    // 目录 + GLOB_MARK：匹配到的目录带尾 '/'
    let (rc, paths) = glob_run("/tmp/globtest_dir", GLOB_MARK);
    check_i64("glob dir returns 0", 0, rc as i64);
    check("glob dir GLOB_MARK", "/tmp/globtest_dir/", paths.first().map(|s| s.as_str()).unwrap_or(""));

    // 无匹配：默认返回 GLOB_NOMATCH
    let (rc, _) = glob_run("/tmp/globtest_zzz_*", 0);
    check_i64("glob nomatch", GLOB_NOMATCH as i64, rc as i64);

    // GLOB_NOCHECK：把模式本身返回
    let (rc, paths) = glob_run("/tmp/globtest_zzz_*", GLOB_NOCHECK);
    check_i64("glob nocheck rc", 0, rc as i64);
    check_i64("glob nocheck count", 1, paths.len() as i64);
    check("glob nocheck path", "/tmp/globtest_zzz_*", paths.first().map(|s| s.as_str()).unwrap_or(""));

    for f in ["/tmp/globtest_a.txt", "/tmp/globtest_b.txt", "/tmp/globtest_c.log"] {
        remove(f);
    }
    let _ = unsafe { rmdir(c"/tmp/globtest_dir".as_ptr()) };
}

fn fnmatch_bits() {
    let cases: &[(&str, &str, c_int, c_int)] = &[
        ("*.txt", "a.txt", 0, 0),
        ("*.txt", "a.log", 0, FNM_NOMATCH),
        ("a?c", "abc", 0, 0),
        ("a?c", "ac", 0, FNM_NOMATCH),
        ("[a-c]x", "bx", 0, 0),
        ("[!a-c]x", "bx", 0, FNM_NOMATCH),
        ("*", ".hidden", 0, 0),
        ("*", ".hidden", FNM_PERIOD, FNM_NOMATCH),
        ("*", "a/b", 0, 0),
        ("*", "a/b", FNM_PATHNAME, FNM_NOMATCH),
        ("a/*", "a/b", FNM_PATHNAME, 0),
        ("ABC", "abc", 0, FNM_NOMATCH),
        ("ABC", "abc", FNM_CASEFOLD, 0),
        ("\\*", "*", 0, 0),
        ("*.c", "a.c", 0, 0),
    ];
    for (pat, name, flags, want) in cases {
        let p = CString::new(*pat).unwrap();
        let n = CString::new(*name).unwrap();
        let got = unsafe { fnmatch(p.as_ptr(), n.as_ptr(), *flags) };
        let label = format!("fnmatch({:?},{:?},0x{:x})", pat, name, flags);
        check_i64(&label, *want as i64, got as i64);
    }
}

fn path_bits() {
    fn call(f: unsafe extern "C" fn(*mut c_char) -> *mut c_char, input: &str) -> String {
        let mut buf = CString::new(input).unwrap().into_bytes_with_nul();
        let p = unsafe { f(buf.as_mut_ptr() as *mut c_char) };
        if p.is_null() {
            return "<null>".to_string();
        }
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    check("basename(/usr/lib)", "lib", &call(basename, "/usr/lib"));
    check("basename(/usr/)", "usr", &call(basename, "/usr/"));
    check("basename(/)", "/", &call(basename, "/"));
    check("basename(///)", "/", &call(basename, "///"));
    check("basename(a)", "a", &call(basename, "a"));
    check("basename(a/)", "a", &call(basename, "a/"));

    check("dirname(/usr/lib)", "/usr", &call(dirname, "/usr/lib"));
    check("dirname(/usr/)", "/", &call(dirname, "/usr/"));
    check("dirname(/)", "/", &call(dirname, "/"));
    check("dirname(a)", ".", &call(dirname, "a"));
    check("dirname(/a)", "/", &call(dirname, "/a"));
    check("dirname(//a/b)", "//a", &call(dirname, "//a/b"));
}

fn locale_bits() {
    unsafe {
        check_i64("iswalpha('A')", 1, iswalpha('A' as u32) as i64);
        check_i64("iswalpha('1')", 0, iswalpha('1' as u32) as i64);
        check_i64("iswdigit('5')", 1, iswdigit('5' as u32) as i64);
        check_i64("iswspace('\\t')", 1, iswspace('\t' as u32) as i64);
        check_i64("iswprint(' ')", 1, iswprint(' ' as u32) as i64);
        check_i64("iswprint(0x7f)", 0, iswprint(0x7f) as i64);
        check_i64("towupper('a')", 'A' as i64, towupper('a' as u32) as i64);
        check_i64("towlower('Z')", 'z' as i64, towlower('Z' as u32) as i64);

        let alpha = wctype(c"alpha".as_ptr());
        check_i64("wctype(alpha) nonzero", 1, (alpha != 0) as i64);
        check_i64("iswctype('x',alpha)", 1, iswctype('x' as u32, alpha) as i64);
        check_i64("iswctype('7',alpha)", 0, iswctype('7' as u32, alpha) as i64);
        check_i64("wctype(nope) == 0", 1, (wctype(c"nope".as_ptr()) == 0) as i64);

        // C locale：一字节 = 一字符
        let mut wc: u32 = 0xffff_ffff;
        let nul = [0u8; 1];
        let n = mbrtowc(&mut wc, c"A".as_ptr(), 1, ptr::null_mut());
        check_i64("mbrtowc len", 1, n as i64);
        check_i64("mbrtowc value", 'A' as i64, wc as i64);
        let n = mbrtowc(&mut wc, nul.as_ptr() as *const c_char, 1, ptr::null_mut());
        check_i64("mbrtowc NUL", 0, n as i64);
        check_i64("mbrtowc NUL value", 0, wc as i64);

        let mut bytes = [0u8; 8];
        let n = wcrtomb(bytes.as_mut_ptr() as *mut c_char, 'Z' as u32, ptr::null_mut());
        check_i64("wcrtomb len", 1, n as i64);
        check_i64("wcrtomb byte", 'Z' as i64, bytes[0] as i64);
        check_i64("mbsinit(NULL)", 1, mbsinit(ptr::null()) as i64);

        let a = CString::new("abc").unwrap();
        let b = CString::new("abd").unwrap();
        let c = CString::new("abc").unwrap();
        check_i64("strcoll(a,b)<0", 1, (strcoll(a.as_ptr(), b.as_ptr()) < 0) as i64);
        check_i64("strcoll(a,a)==0", 0, strcoll(a.as_ptr(), c.as_ptr()) as i64);
        check_i64("strcoll(b,a)>0", 1, (strcoll(b.as_ptr(), a.as_ptr()) > 0) as i64);

        // reallocarray：扩容后内容保留，溢出返回 NULL
        let p = reallocarray(ptr::null_mut(), 4, 8);
        check_i64("reallocarray alloc", 1, (!p.is_null()) as i64);
        if !p.is_null() {
            for i in 0..4 {
                *(p as *mut u64).add(i) = (i as u64) + 1;
            }
            let q = reallocarray(p, 8, 8);
            check_i64("reallocarray grow", 1, (!q.is_null()) as i64);
            if !q.is_null() {
                let mut ok = true;
                for i in 0..4 {
                    if *(q as *const u64).add(i) != (i as u64) + 1 {
                        ok = false;
                    }
                }
                check_i64("reallocarray keeps content", 1, ok as i64);
                free(q);
            } else {
                free(p);
            }
        }
        let huge = reallocarray(ptr::null_mut(), usize::MAX / 2, 4);
        check_i64("reallocarray overflow is NULL", 1, huge.is_null() as i64);
        if !huge.is_null() {
            free(huge);
        }

        // 没有登录记录源：getlogin() 返回 NULL（glob 的 ~ 展开会退化到 HOME）
        check_i64("getlogin is NULL", 1, getlogin().is_null() as i64);
    }
}

fn main() {
    glob_basics();
    fnmatch_bits();
    path_bits();
    locale_bits();

    unsafe {
        if FAILURES == 0 {
            println!("globtest: all ok");
            std::process::exit(0);
        } else {
            let msg = format!("globtest: FAILED ({})\n", FAILURES);
            c_write(2, msg.as_bytes());
            std::process::exit(1);
        }
    }
}
