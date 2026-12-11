// cstrtest — FreeBSD libc string/ctype 层的最小功能回归（P0）。
//
// 断言全部走 libsystem.so 导出的 C 符号（由 third_party/freebsd/libc 编译进来），
// 与 Rust 侧实现互为参照；失败时打印 FAIL 行并以非零码退出。
#![feature(restricted_std)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

extern "C" {
    fn strlen(s: *const c_char) -> usize;
    fn strnlen(s: *const c_char, max: usize) -> usize;
    fn strcmp(a: *const c_char, b: *const c_char) -> c_int;
    fn strncmp(a: *const c_char, b: *const c_char, n: usize) -> c_int;
    fn strcpy(dst: *mut c_char, src: *const c_char) -> *mut c_char;
    fn strncpy(dst: *mut c_char, src: *const c_char, n: usize) -> *mut c_char;
    fn stpcpy(dst: *mut c_char, src: *const c_char) -> *mut c_char;
    fn stpncpy(dst: *mut c_char, src: *const c_char, n: usize) -> *mut c_char;
    fn strcat(dst: *mut c_char, src: *const c_char) -> *mut c_char;
    fn strncat(dst: *mut c_char, src: *const c_char, n: usize) -> *mut c_char;
    fn strchr(s: *const c_char, c: c_int) -> *mut c_char;
    fn strrchr(s: *const c_char, c: c_int) -> *mut c_char;
    fn strchrnul(s: *const c_char, c: c_int) -> *mut c_char;
    fn strstr(h: *const c_char, n: *const c_char) -> *mut c_char;
    fn strnstr(h: *const c_char, n: *const c_char, len: usize) -> *mut c_char;
    fn strspn(s: *const c_char, accept: *const c_char) -> usize;
    fn strcspn(s: *const c_char, reject: *const c_char) -> usize;
    fn strpbrk(s: *const c_char, accept: *const c_char) -> *mut c_char;
    fn strsep(sp: *mut *mut c_char, delim: *const c_char) -> *mut c_char;
    fn strtok_r(s: *mut c_char, delim: *const c_char, save: *mut *mut c_char) -> *mut c_char;
    fn strdup(s: *const c_char) -> *mut c_char;
    fn strndup(s: *const c_char, n: usize) -> *mut c_char;
    fn strlcpy(dst: *mut c_char, src: *const c_char, n: usize) -> usize;
    fn strlcat(dst: *mut c_char, src: *const c_char, n: usize) -> usize;
    fn strverscmp(a: *const c_char, b: *const c_char) -> c_int;

    fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> c_int;
    fn memchr(s: *const c_void, c: c_int, n: usize) -> *mut c_void;
    fn memrchr(s: *const c_void, c: c_int, n: usize) -> *mut c_void;
    fn memmem(h: *const c_void, hl: usize, n: *const c_void, nl: usize) -> *mut c_void;
    fn memccpy(d: *mut c_void, s: *const c_void, c: c_int, n: usize) -> *mut c_void;
    fn mempcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void;
    fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> c_int;
    fn bcopy(s: *const c_void, d: *mut c_void, n: usize);
    fn ffs(i: c_int) -> c_int;
    fn fls(i: c_int) -> c_int;

    fn isalpha(c: c_int) -> c_int;
    fn isdigit(c: c_int) -> c_int;
    fn isspace(c: c_int) -> c_int;
    fn isxdigit(c: c_int) -> c_int;
    fn tolower(c: c_int) -> c_int;
    fn toupper(c: c_int) -> c_int;
    fn toascii(c: c_int) -> c_int;

    fn malloc(n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

struct Checker {
    pass: usize,
    fail: usize,
}

impl Checker {
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        if ok {
            self.pass += 1;
        } else {
            self.fail += 1;
            println!("FAIL {name}: {detail}");
        }
    }
}

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return "<null>".to_string();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn main() {
    let mut c = Checker { pass: 0, fail: 0 };

    // ---- strlen / strnlen ----
    let empty = cs("");
    let abc = cs("abc");
    let long = cs(&"x".repeat(1000));
    unsafe {
        c.check("strlen(empty)", strlen(empty.as_ptr()) == 0, "expected 0");
        c.check("strlen(abc)", strlen(abc.as_ptr()) == 3, "expected 3");
        c.check("strlen(1000)", strlen(long.as_ptr()) == 1000, "expected 1000");
        c.check("strnlen(4)", strnlen(long.as_ptr(), 4) == 4, "expected 4");
        c.check("strnlen(huge)", strnlen(abc.as_ptr(), 99) == 3, "expected 3");
    }

    // ---- strcmp / strncmp ----
    let abd = cs("abd");
    let abc2 = cs("abc");
    unsafe {
        c.check("strcmp(eq)", strcmp(abc.as_ptr(), abc2.as_ptr()) == 0, "expected 0");
        c.check("strcmp(lt)", strcmp(abc.as_ptr(), abd.as_ptr()) < 0, "expected <0");
        c.check("strcmp(gt)", strcmp(abd.as_ptr(), abc.as_ptr()) > 0, "expected >0");
        c.check("strncmp(eq,2)", strncmp(abc.as_ptr(), abd.as_ptr(), 2) == 0, "expected 0");
        c.check("strncmp(lt,3)", strncmp(abc.as_ptr(), abd.as_ptr(), 3) < 0, "expected <0");
    }

    // ---- strcpy / strncpy / stpcpy / stpncpy ----
    unsafe {
        let mut buf = [0xAAu8; 8];
        let ret = strcpy(buf.as_mut_ptr() as *mut c_char, abc.as_ptr());
        c.check("strcpy(ret)", ret == buf.as_mut_ptr() as *mut c_char, "must return dst");
        c.check("strcpy(val)", cstr(buf.as_ptr() as *const c_char) == "abc", "expected abc");

        let mut nbuf = [0xAAu8; 8];
        strncpy(nbuf.as_mut_ptr() as *mut c_char, abc.as_ptr(), 8);
        c.check("strncpy(pad)", cstr(nbuf.as_ptr() as *const c_char) == "abc", "expected abc");
        c.check("strncpy(zero)", nbuf[3] == 0 && nbuf[7] == 0, "tail must be NUL padded");

        let mut pbuf = [0u8; 8];
        let end = stpcpy(pbuf.as_mut_ptr() as *mut c_char, abc.as_ptr());
        c.check("stpcpy(end)", end == (pbuf.as_ptr() as *mut c_char).wrapping_add(3), "must point at NUL");

        let mut pnbuf = [0xAAu8; 8];
        let pend = stpncpy(pnbuf.as_mut_ptr() as *mut c_char, abc.as_ptr(), 8);
        c.check("stpncpy(end)", pend == (pnbuf.as_ptr() as *mut c_char).wrapping_add(3), "must point at NUL");
        c.check("stpncpy(val)", cstr(pnbuf.as_ptr() as *const c_char) == "abc", "expected abc");

        let mut cat = [0u8; 16];
        strcpy(cat.as_mut_ptr() as *mut c_char, abc.as_ptr());
        strcat(cat.as_mut_ptr() as *mut c_char, abd.as_ptr());
        c.check("strcat", cstr(cat.as_ptr() as *const c_char) == "abcabd", "expected abcabd");

        let mut ncat = [0u8; 16];
        strcpy(ncat.as_mut_ptr() as *mut c_char, abc.as_ptr());
        strncat(ncat.as_mut_ptr() as *mut c_char, abd.as_ptr(), 2);
        c.check("strncat", cstr(ncat.as_ptr() as *const c_char) == "abcab", "expected abcab");
    }

    // ---- strchr / strrchr / strchrnul / strstr / strnstr ----
    let hay = cs("abcabc");
    let needle = cs("bc");
    unsafe {
        let p = strchr(hay.as_ptr(), b'b' as c_int);
        c.check("strchr", cstr(p) == "bcabc", "expected tail from first b");
        let p = strrchr(hay.as_ptr(), b'b' as c_int);
        c.check("strrchr", cstr(p) == "bc", "expected tail from last b");
        let p = strchr(hay.as_ptr(), 0);
        c.check("strchr(NUL)", cstr(p) == "", "must point at terminator");
        let p = strchrnul(hay.as_ptr(), b'z' as c_int);
        c.check("strchrnul(miss)", cstr(p) == "", "must point at terminator");
        let p = strstr(hay.as_ptr(), needle.as_ptr());
        c.check("strstr", cstr(p) == "bcabc", "expected first match");
        let p = strnstr(hay.as_ptr(), needle.as_ptr(), 2);
        c.check("strnstr(too short)", p.is_null(), "must be NULL");
        let p = strnstr(hay.as_ptr(), needle.as_ptr(), 3);
        c.check("strnstr(hit)", cstr(p) == "bcabc", "expected match");
    }

    // ---- strspn / strcspn / strpbrk ----
    let mixed = cs("abc123");
    let letters = cs("abc");
    let digits = cs("123");
    unsafe {
        c.check("strspn", strspn(mixed.as_ptr(), letters.as_ptr()) == 3, "expected 3");
        c.check("strcspn", strcspn(mixed.as_ptr(), digits.as_ptr()) == 3, "expected 3");
        let p = strpbrk(mixed.as_ptr(), digits.as_ptr());
        c.check("strpbrk", cstr(p) == "123", "expected digits tail");
    }

    // ---- strsep / strtok_r ----
    unsafe {
        let mut text = cs("a,b,,c");
        let mut p = text.as_ptr() as *mut c_char;
        let comma = cs(",");
        let mut parts = Vec::new();
        loop {
            let tok = strsep(&mut p, comma.as_ptr());
            if tok.is_null() {
                break;
            }
            parts.push(cstr(tok));
        }
        c.check("strsep", parts == ["a", "b", "", "c"], &format!("got {parts:?}"));

        let text2 = cs(" a  b ");
        let space = cs(" ");
        let mut save: *mut c_char = ptr::null_mut();
        let mut cursor: *mut c_char = text2.as_ptr() as *mut c_char;
        let mut toks = Vec::new();
        loop {
            let tok = strtok_r(cursor, space.as_ptr(), &mut save);
            cursor = ptr::null_mut(); // 后续调用必须传 NULL
            if tok.is_null() {
                break;
            }
            toks.push(cstr(tok));
        }
        c.check("strtok_r", toks == ["a", "b"], &format!("got {toks:?}"));
    }

    // ---- strdup / strndup / strlcpy / strlcat ----
    unsafe {
        let dup = strdup(abc.as_ptr());
        c.check("strdup", !dup.is_null() && cstr(dup) == "abc", "expected copy");
        free(dup as *mut c_void);

        let ndup = strndup(abc.as_ptr(), 2);
        c.check("strndup", !ndup.is_null() && cstr(ndup) == "ab", "expected prefix");
        free(ndup as *mut c_void);

        let mut small = [0u8; 4];
        let n = strlcpy(small.as_mut_ptr() as *mut c_char, abd.as_ptr(), small.len());
        c.check("strlcpy(ret)", n == 3, "must return strlen(src)");
        c.check("strlcpy(val)", cstr(small.as_ptr() as *const c_char) == "abd", "expected abd");
        let n = strlcpy(small.as_mut_ptr() as *mut c_char, long.as_ptr(), small.len());
        c.check("strlcpy(trunc)", n == 1000, "must return full length");
        c.check("strlcpy(nul)", small[3] == 0, "must NUL terminate");

        let mut cat = [0u8; 6];
        strlcpy(cat.as_mut_ptr() as *mut c_char, abc.as_ptr(), cat.len());
        let n = strlcat(cat.as_mut_ptr() as *mut c_char, abd.as_ptr(), cat.len());
        c.check("strlcat(ret)", n == 6, "must return would-be length");
        c.check("strlcat(val)", cstr(cat.as_ptr() as *const c_char) == "abcab", "expected abcab");
        c.check("strlcat(nul)", cat[5] == 0, "must NUL terminate");
    }

    // ---- strverscmp ----
    let a2 = cs("a2");
    let a10 = cs("a10");
    let a10b = cs("a10");
    unsafe {
        c.check("strverscmp(nat)", strverscmp(a2.as_ptr(), a10.as_ptr()) < 0, "a2 < a10");
        c.check("strverscmp(eq)", strverscmp(a10.as_ptr(), a10b.as_ptr()) == 0, "a10 == a10");
    }

    // ---- mem* ----
    unsafe {
        let a = [1u8, 2, 3, 4, 5];
        let b = [1u8, 2, 9, 4, 5];
        c.check("memcmp(eq)", memcmp(a.as_ptr() as *const c_void, a.as_ptr() as *const c_void, 5) == 0, "expected 0");
        c.check("memcmp(lt)", memcmp(a.as_ptr() as *const c_void, b.as_ptr() as *const c_void, 5) < 0, "expected <0");

        let p = memchr(a.as_ptr() as *const c_void, 3, 5) as *const u8;
        c.check("memchr", !p.is_null() && *p == 3, "expected &3");
        let p = memchr(a.as_ptr() as *const c_void, 9, 5);
        c.check("memchr(miss)", p.is_null(), "expected NULL");

        let p = memrchr(a.as_ptr() as *const c_void, 3, 5) as *const u8;
        c.check("memrchr", !p.is_null() && *p == 3, "expected &3");

        let h = b"hello world";
        let n = b"world";
        let p = memmem(h.as_ptr() as *const c_void, h.len(), n.as_ptr() as *const c_void, n.len()) as *const u8;
        c.check("memmem", !p.is_null() && p == h[6..].as_ptr(), "expected offset 6");

        let mut dst = [0u8; 8];
        let stop = memccpy(dst.as_mut_ptr() as *mut c_void, b"abcde".as_ptr() as *const c_void, b'c' as c_int, 5);
        c.check("memccpy(stop)", stop == dst.as_mut_ptr().wrapping_add(3) as *mut c_void, "expected dst+3");
        c.check("memccpy(val)", &dst[..3] == b"abc", "expected abc");

        let mut dst2 = [0u8; 8];
        let end = mempcpy(dst2.as_mut_ptr() as *mut c_void, b"xyz".as_ptr() as *const c_void, 3);
        c.check("mempcpy(end)", end == dst2.as_mut_ptr().wrapping_add(3) as *mut c_void, "expected dst+3");
        c.check("mempcpy(val)", &dst2[..3] == b"xyz", "expected xyz");

        let mut dst3 = [0u8; 4];
        bcopy(b"wxyz".as_ptr() as *const c_void, dst3.as_mut_ptr() as *mut c_void, 4);
        c.check("bcopy", &dst3 == b"wxyz", "expected wxyz");
        c.check("bcmp(eq)", bcmp(dst3.as_ptr() as *const c_void, b"wxyz".as_ptr() as *const c_void, 4) == 0, "expected 0");
    }

    // ---- ffs / fls ----
    unsafe {
        c.check("ffs(0)", ffs(0) == 0, "expected 0");
        c.check("ffs(1)", ffs(1) == 1, "expected 1");
        c.check("ffs(8)", ffs(8) == 4, "expected 4");
        c.check("fls(0)", fls(0) == 0, "expected 0");
        c.check("fls(1)", fls(1) == 1, "expected 1");
        c.check("fls(8)", fls(8) == 4, "expected 4");
    }

    // ---- ctype ----
    unsafe {
        c.check("isalpha(A)", isalpha(b'A' as c_int) != 0, "expected true");
        c.check("isalpha(1)", isalpha(b'1' as c_int) == 0, "expected false");
        c.check("isdigit(5)", isdigit(b'5' as c_int) != 0, "expected true");
        c.check("isspace(\\t)", isspace(b'\t' as c_int) != 0, "expected true");
        c.check("isxdigit(f)", isxdigit(b'f' as c_int) != 0, "expected true");
        c.check("isxdigit(g)", isxdigit(b'g' as c_int) == 0, "expected false");
        c.check("tolower(A)", tolower(b'A' as c_int) == b'a' as c_int, "expected a");
        c.check("toupper(z)", toupper(b'z' as c_int) == b'Z' as c_int, "expected Z");
        c.check("toascii(0xE9)", toascii(0xE9) == 0x69, "expected 0x69");
    }

    // ---- malloc 归属：C 层与 Rust 侧共用 libsystem 分配器 ----
    unsafe {
        let p = malloc(64) as *mut u8;
        c.check("malloc", !p.is_null(), "expected non-null");
        if !p.is_null() {
            ptr::write_bytes(p, 0x5A, 64);
            c.check("malloc(write)", *p == 0x5A && *p.add(63) == 0x5A, "write/read back failed");
            free(p as *mut c_void);
        }
    }

    println!("cstrtest: {} checks, {} failures", c.pass + c.fail, c.fail);
    if c.fail == 0 {
        println!("cstrtest: all ok");
    } else {
        println!("cstrtest: FAILED");
        std::process::exit(1);
    }
}
