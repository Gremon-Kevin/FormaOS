// cstdiotest — FormaOS C 运行时 P1/P2 回归：printf 家族 + stdio 流 + stdlib。
//
// 断言全部打 libsystem.so 导出的 C 符号（自写实现），期望表锁死行为：
//   P1：返回值（含截断）、flags/width/precision、长度修饰、%n、%f/%e/%g、
//       位置参数。
//   P2：fopen/fwrite/fread/fseek/ftell/rewind/fgets/ungetc/feof/fclose，
//       qsort/bsearch/strtol 家族/atoi/abs。
//
// 失败打印 FAIL 行并以非零码退出；全通过打印 "cstdiotest: all ok"。
#![feature(restricted_std)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_longlong, c_uint, c_ulong, c_ulonglong, c_void};
use std::ptr;

extern "C" {
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;

    fn snprintf(buf: *mut c_char, n: usize, fmt: *const c_char, ...) -> c_int;
    fn vsnprintf(buf: *mut c_char, n: usize, fmt: *const c_char, ap: *mut c_void) -> c_int;
    fn printf(fmt: *const c_char, ...) -> c_int;
    fn fprintf(fp: *mut c_void, fmt: *const c_char, ...) -> c_int;
    fn sprintf(buf: *mut c_char, fmt: *const c_char, ...) -> c_int;
    fn puts(s: *const c_char) -> c_int;
    fn putchar(c: c_int) -> c_int;

    fn fopen(path: *const c_char, mode: *const c_char) -> *mut c_void;
    fn fclose(fp: *mut c_void) -> c_int;
    fn fwrite(ptr: *const c_void, size: usize, n: usize, fp: *mut c_void) -> usize;
    fn fread(ptr: *mut c_void, size: usize, n: usize, fp: *mut c_void) -> usize;
    fn fflush(fp: *mut c_void) -> c_int;
    fn fseek(fp: *mut c_void, off: c_long, whence: c_int) -> c_int;
    fn ftell(fp: *mut c_void) -> c_long;
    fn rewind(fp: *mut c_void);
    fn fgets(buf: *mut c_char, n: c_int, fp: *mut c_void) -> *mut c_char;
    fn ungetc(c: c_int, fp: *mut c_void) -> c_int;
    fn fgetc(fp: *mut c_void) -> c_int;
    fn tolower(c: c_int) -> c_int;
    fn toupper(c: c_int) -> c_int;
    fn feof(fp: *mut c_void) -> c_int;
    fn ferror(fp: *mut c_void) -> c_int;
    fn fileno(fp: *mut c_void) -> c_int;
    fn perror(s: *const c_char);
    fn strerror(errnum: c_int) -> *mut c_char;
    fn sscanf(s: *const c_char, fmt: *const c_char, ...) -> c_int;
    fn strtod(s: *const c_char, end: *mut *mut c_char) -> f64;
    fn strtof(s: *const c_char, end: *mut *mut c_char) -> f32;
    fn fscanf(fp: *mut c_void, fmt: *const c_char, ...) -> c_int;
    fn fgetpos(fp: *mut c_void, pos: *mut c_long) -> c_int;
    fn fsetpos(fp: *mut c_void, pos: *const c_long) -> c_int;
    fn tmpfile() -> *mut c_void;
    fn strptime(s: *const c_char, fmt: *const c_char, tm: *mut CTm) -> *mut c_char;
    fn strftime(buf: *mut c_char, n: usize, fmt: *const c_char, tm: *const CTm) -> usize;
    fn swscanf(s: *const u32, fmt: *const u32, ...) -> c_int;
    fn swprintf(buf: *mut u32, n: usize, fmt: *const u32, ...) -> c_int;
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
    fn mbrtowc(wc: *mut u32, s: *const c_char, n: usize, ps: *mut c_void) -> usize;
    fn wcrtomb(s: *mut c_char, wc: u32, ps: *mut c_void) -> usize;
    fn iswalpha(wc: u32) -> c_int;
    fn towupper(wc: u32) -> u32;
    fn wcwidth(wc: u32) -> c_int;
    fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    fn tzset();
    fn localtime_r(t: *const i64, tm: *mut CTm) -> *mut CTm;
    fn setjmp(env: *mut u8) -> c_int;
    fn longjmp(env: *mut u8, val: c_int) -> !;
    fn sigsetjmp(env: *mut u8, savemask: c_int) -> c_int;
    fn siglongjmp(env: *mut u8, val: c_int) -> !;
    fn sigprocmask(how: c_int, set: *const u64, old: *mut u64) -> c_int;

    fn qsort(base: *mut c_void, n: usize, size: usize, cmp: extern "C" fn(*const c_void, *const c_void) -> c_int);
    fn bsearch(
        key: *const c_void,
        base: *const c_void,
        n: usize,
        size: usize,
        cmp: extern "C" fn(*const c_void, *const c_void) -> c_int,
    ) -> *mut c_void;
    fn strtol(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_long;
    fn strtoll(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_longlong;
    fn strtoul(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulong;
    fn strtoull(s: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulonglong;
    fn atoi(s: *const c_char) -> c_int;
    fn abs(v: c_int) -> c_int;

    fn __errno_location() -> *mut c_int;
}

static mut FAILURES: u32 = 0;

#[repr(C)]
struct CTm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

fn fail(what: &str, expected: &str, got: &str) {
    unsafe { FAILURES += 1 };
    // 用 dprintf 风格直接写到 stderr，避免自身被测试目标影响。
    let msg = format!("FAIL {}: expected {:?} got {:?}\n", what, expected, got);
    c_write(2, msg.as_bytes());
}

fn c_write(fd: c_int, data: &[u8]) {
    unsafe {
        let _ = write(fd, data.as_ptr() as *const c_void, data.len());
    }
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

macro_rules! sn {
    ($fmt:literal $(, $arg:expr)*) => {{
        let cfmt = CString::new($fmt).unwrap();
        let mut buf = [0u8; 512];
        let n = unsafe {
            snprintf(
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
                cfmt.as_ptr()
                $(, $arg)*
            )
        };
        let text = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
            .to_string_lossy()
            .into_owned();
        (text, n)
    }};
}

macro_rules! check_sn {
    ($expected:literal, $fmt:literal $(, $arg:expr)*) => {{
        let (text, n) = sn!($fmt $(, $arg)*);
        check($fmt, $expected, &text);
        check_i64(concat!($fmt, " (return)"), $expected.len() as i64, n as i64);
    }};
}

extern "C" fn cmp_i32(a: *const c_void, b: *const c_void) -> c_int {
    unsafe {
        let x = *(a as *const i32);
        let y = *(b as *const i32);
        x.cmp(&y) as c_int
    }
}

fn printf_family() {
    // 整数 / 标志 / 宽度 / 精度
    check_sn!("42", "%d", 42i32);
    check_sn!("  42", "%4d", 42i32);
    check_sn!("42  |", "%-4d|", 42i32);
    check_sn!("00042", "%05d", 42i32);
    check_sn!("+42", "%+d", 42i32);
    check_sn!(" 42", "% d", 42i32);
    check_sn!("-42", "%d", -42i32);
    check_sn!("00042", "%.5d", 42i32);
    check_sn!("", "%.0d", 0i32);
    check_sn!("2a", "%x", 42u32);
    check_sn!("0x2a", "%#x", 42u32);
    check_sn!("2A", "%X", 42u32);
    check_sn!("52", "%o", 42u32);
    check_sn!("052", "%#o", 42u32);
    check_sn!("4294967295", "%u", 4294967295u32);
    check_sn!("-1", "%d", -1i32);

    // 长度修饰
    check_sn!("7", "%hhd", 7i32);
    check_sn!("-1", "%hhd", 255i32);
    check_sn!("300", "%hd", 300i32);
    check_sn!("-9223372036854775808", "%lld", i64::MIN);
    check_sn!("9223372036854775807", "%lld", i64::MAX);
    let big: c_long = 1234567890123;
    check_sn!("1234567890123", "%ld", big);
    check_sn!("18446744073709551615", "%llu", u64::MAX);
    check_sn!("8", "%zu", 8usize);

    // 字符 / 字符串 / 指针 / 百分号
    check_sn!("A", "%c", 'A' as c_int);
    check_sn!("  A", "%3c", 'A' as c_int);
    check_sn!("hello", "%s", c"hello".as_ptr());
    check_sn!("hel", "%.3s", c"hello".as_ptr());
    check_sn!("     hello", "%10s", c"hello".as_ptr());
    check_sn!("hello     |", "%-10s|", c"hello".as_ptr());
    check_sn!("(null)", "%s", ptr::null::<c_char>());
    check_sn!("0x0", "%p", 0usize as *const c_void);
    check_sn!("0x2a", "%p", 0x2ausize as *const c_void);
    check_sn!("100%", "100%%");

    // %n：写入目前计数
    unsafe {
        let cfmt = CString::new("abc%n").unwrap();
        let mut buf = [0u8; 32];
        let mut count: c_int = -1;
        let n = snprintf(
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
            cfmt.as_ptr(),
            &mut count as *mut c_int,
        );
        check_i64("%n return", 3, n as i64);
        check_i64("%n count", 3, count as i64);
        let text = CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned();
        check("%n text", "abc", &text);
    }

    // 浮点
    check_sn!("1.500000", "%f", 1.5f64);
    check_sn!("3.14", "%.2f", 3.14159f64);
    check_sn!("  3.14", "%6.2f", 3.14159f64);
    check_sn!("3.14  |", "%-6.2f|", 3.14159f64);
    check_sn!("003.14", "%06.2f", 3.14159f64);
    check_sn!("-0.000000", "%f", -0.0f64);
    check_sn!("0", "%.0f", 0.5f64);
    check_sn!("2", "%.0f", 1.5f64);
    check_sn!("2", "%.0f", 2.5f64);
    check_sn!("0.12", "%.2f", 0.125f64);
    check_sn!("0.38", "%.2f", 0.375f64);
    check_sn!("0.1", "%.1f", 0.06f64);
    check_sn!("10.0", "%.1f", 9.99f64);
    check_sn!("1.234500e+03", "%e", 1234.5f64);
    check_sn!("1e+00", "%.0e", 1.0f64);
    check_sn!("1.500000e-05", "%e", 0.000015f64);
    check_sn!("0.0001", "%g", 0.0001f64);
    check_sn!("100000", "%g", 100000.0f64);
    check_sn!("1e+07", "%g", 10000000.0f64);
    check_sn!("1.23457e+08", "%g", 123456789.0f64);
    check_sn!("3.14159", "%g", 3.14159265358979f64);
    check_sn!("3.14", "%.3g", 3.14159f64);
    check_sn!("INF", "%F", f64::INFINITY);
    check_sn!("nan", "%f", f64::NAN);
    check_sn!("1.000000", "%f", 1.0f64);

    // %a/%A 十六进制浮点
    check_sn!("0x1p+0", "%a", 1.0f64);
    check_sn!("0x1p-1", "%a", 0.5f64);
    check_sn!("0x1.8p+0", "%a", 1.5f64);
    check_sn!("0x1p+1", "%a", 2.0f64);
    check_sn!("0x1.fep+7", "%a", 255.0f64);
    check_sn!("0X1P+0", "%A", 1.0f64);
    check_sn!("0x0p+0", "%a", 0.0f64);
    check_sn!("-0x0p+0", "%a", -0.0f64);
    check_sn!("0x1.00p+0", "%.2a", 1.0f64);
    check_sn!("0x1.p+0", "%#.0a", 1.0f64);
    check_sn!("0x0.0000000000001p-1022", "%a", f64::from_bits(1));
    check_sn!("  0x1p+0", "%8a", 1.0f64);
    check_sn!("INF", "%A", f64::INFINITY);

    // %m：errno 文本（与 strerror 同源）
    unsafe {
        let c = CString::new("strerror-check").unwrap();
        *__errno_location() = 2; // ENOENT
        let msg = CStr::from_ptr(strerror(2)).to_string_lossy().into_owned();
        let (text, _) = sn!("%m");
        check("%m text", &msg, &text);
        *__errno_location() = 0;
        let _ = c;
    }

    // 宽字符：%ls/%lc（C locale：一字节一字符）
    let whello: [u32; 6] = [104, 101, 108, 108, 111, 0];
    let whi: [u32; 3] = [104, 105, 0];
    check_sn!("hello", "%ls", whello.as_ptr());
    check_sn!("hel", "%.3ls", whello.as_ptr());
    check_sn!("  hi", "%4ls", whi.as_ptr());
    check_sn!("A", "%lc", 'A' as c_int);

    // 位置参数
    check_sn!("2 1", "%2$d %1$d", 1i32, 2i32);
    check_sn!("a-b-a", "%1$s-%2$s-%1$s", c"a".as_ptr(), c"b".as_ptr());

    // 截断：返回值是"应有的长度"，缓冲只写 cap-1 + NUL
    unsafe {
        let cfmt = CString::new("%s").unwrap();
        let mut small = [0x7fu8; 5];
        let n = snprintf(
            small.as_mut_ptr() as *mut c_char,
            small.len(),
            cfmt.as_ptr(),
            c"abcdef".as_ptr(),
        );
        check_i64("snprintf truncation return", 6, n as i64);
        check("snprintf truncation bytes", "abcd", &String::from_utf8_lossy(&small[..4]));
        check_i64("snprintf truncation NUL", 0, small[4] as i64);
    }
    // 无缓冲（size 0）只算长度
    unsafe {
        let cfmt = CString::new("%d-%s").unwrap();
        let n = snprintf(
            ptr::null_mut(),
            0,
            cfmt.as_ptr(),
            7i32,
            c"abc".as_ptr(),
        );
        check_i64("snprintf(NULL,0)", 5, n as i64);
    }
    // sprintf 无界
    unsafe {
        let cfmt = CString::new("[%s:%d]").unwrap();
        let mut buf = [0u8; 64];
        let n = sprintf(buf.as_mut_ptr() as *mut c_char, cfmt.as_ptr(), c"k".as_ptr(), 1i32);
        let text = CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned();
        check("sprintf", "[k:1]", &text);
        check_i64("sprintf return", 5, n as i64);
    }
    let _ = vsnprintf;
    let _ = fflush;
}

fn stdio_files() {
    let path = CString::new("/tmp/cstdiotest.txt").unwrap();
    let mode_w = CString::new("w").unwrap();
    let mode_r = CString::new("r").unwrap();

    unsafe {
        let fp = fopen(path.as_ptr(), mode_w.as_ptr());
        if fp.is_null() {
            fail("fopen(w)", "non-null", "null");
            return;
        }
        check_i64("fileno is open", 1, (fileno(fp) >= 0) as i64);
        let line = b"line one\nline two\n";
        check_i64("fwrite", line.len() as i64, fwrite(line.as_ptr() as *const c_void, 1, line.len(), fp) as i64);
        check_i64("ftell after write", line.len() as i64, ftell(fp) as i64);
        check_i64("fprintf", 6, fprintf(fp, CString::new("01234\n").unwrap().as_ptr()) as i64);
        let r = fclose(fp);
        check_i64("fclose", 0, r as i64);

        // 读回：fgets + fseek/ftell + ungetc + feof
        let fp = fopen(path.as_ptr(), mode_r.as_ptr());
        if fp.is_null() {
            fail("fopen(r)", "non-null", "null");
            return;
        }
        let mut buf = [0u8; 64];
        let got = fgets(buf.as_mut_ptr() as *mut c_char, 32, fp);
        if got.is_null() {
            fail("fgets", "non-null", "null");
        } else {
            let text = CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned();
            check("fgets line1", "line one\n", &text);
        }
        check_i64("ftell after fgets line1", 9, ftell(fp) as i64);
        // ungetc 把 'l' 推回，再 fgetc 应重新读到它
        let c = fgetc(fp);
        check_i64("fgetc", 'l' as i64, c as i64);
        check_i64("ungetc", 'l' as i64, ungetc(c, fp) as i64);
        check_i64("fgetc after ungetc", 'l' as i64, fgetc(fp) as i64);
        // 回到第 2 行开头（偏移 9）
        check_i64("fseek", 0, fseek(fp, 9, 0) as i64);
        check_i64("ftell after fseek", 9, ftell(fp) as i64);
        let got = fgets(buf.as_mut_ptr() as *mut c_char, 32, fp);
        if got.is_null() {
            fail("fgets line2", "non-null", "null");
        } else {
            let text = CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned();
            check("fgets line2", "line two\n", &text);
        }
        // 读完剩余 6 字节（"01234\n"）后应看到 EOF
        let mut sink = [0u8; 8];
        let n = fread(sink.as_mut_ptr() as *mut c_void, 1, 6, fp);
        check_i64("fread tail", 6, n as i64);
        check("fread tail content", "01234\n", &String::from_utf8_lossy(&sink[..n]));
        let n = fread(sink.as_mut_ptr() as *mut c_void, 1, sink.len(), fp);
        check_i64("fread at EOF", 0, n as i64);
        check_i64("feof", 1, feof(fp) as i64);
        check_i64("ferror", 0, ferror(fp) as i64);
        rewind(fp);
        check_i64("ftell after rewind", 0, ftell(fp) as i64);
        check_i64("rewind clears eof", 0, feof(fp) as i64);

        // fread 整块
        let mut whole = [0u8; 32];
        let n = fread(whole.as_mut_ptr() as *mut c_void, 1, whole.len(), fp);
        check_i64("fread whole", line.len() as i64 + 6, n as i64);
        check("fread content", "line one\nline two\n01234\n", &String::from_utf8_lossy(&whole[..n]));

        // 追加模式
        check_i64("fclose(r)", 0, fclose(fp) as i64);
        let mode_a = CString::new("a").unwrap();
        let fp = fopen(path.as_ptr(), mode_a.as_ptr());
        if fp.is_null() {
            fail("fopen(a)", "non-null", "null");
        } else {
            check_i64("fwrite append", 4, fwrite(b"end\n".as_ptr() as *const c_void, 1, 4, fp) as i64);
            check_i64("ftell append", (line.len() + 6 + 4) as i64, ftell(fp) as i64);
            check_i64("fclose(a)", 0, fclose(fp) as i64);
        }

        // 错误路径：打开不存在的文件
        let missing = CString::new("/tmp/cstdiotest-no-such-file").unwrap();
        let fp = fopen(missing.as_ptr(), mode_r.as_ptr());
        check_i64("fopen missing is null", 1, fp.is_null() as i64);
        let errno = *__errno_location();
        check_i64("fopen missing errno ENOENT", 2, errno as i64);
        perror(CString::new("cstdiotest: expected error").unwrap().as_ptr());
    }

    // 缓冲写 stdout 后由 exit 刷新（本函数结束时还没刷新，后面还有输出）
    unsafe {
        printf(CString::new("cstdiotest: printf -> stdout\n").unwrap().as_ptr());
        puts(CString::new("cstdiotest: puts -> stdout").unwrap().as_ptr());
        putchar('X' as c_int);
        putchar('\n' as c_int);
        fflush(ptr::null_mut());
    }
}

fn stdlib_bits() {
    unsafe {
        // <ctype.h>：EOF 必须原样返回（解析器/流代码普遍依赖它判断输入结束）。
        check_i64("tolower EOF", -1, tolower(-1) as i64);
        check_i64("toupper EOF", -1, toupper(-1) as i64);
        check_i64("tolower A", 'a' as i64, tolower('A' as i64 as c_int) as i64);
        check_i64("toupper z", 'Z' as i64, toupper('z' as i64 as c_int) as i64);

        let mut values: [i32; 10] = [5, 3, 9, 1, 7, 3, 8, 2, 6, 4];
        qsort(
            values.as_mut_ptr() as *mut c_void,
            values.len(),
            std::mem::size_of::<i32>(),
            cmp_i32,
        );
        let sorted: Vec<i32> = values.to_vec();
        check("qsort", "[1, 2, 3, 3, 4, 5, 6, 7, 8, 9]", &format!("{:?}", sorted));

        let key: i32 = 7;
        let hit = bsearch(
            &key as *const i32 as *const c_void,
            values.as_ptr() as *const c_void,
            values.len(),
            std::mem::size_of::<i32>(),
            cmp_i32,
        );
        check_i64("bsearch hit", 7, if hit.is_null() { -1 } else { *(hit as *const i32) as i64 });
        let missing: i32 = 10;
        let miss = bsearch(
            &missing as *const i32 as *const c_void,
            values.as_ptr() as *const c_void,
            values.len(),
            std::mem::size_of::<i32>(),
            cmp_i32,
        );
        check_i64("bsearch miss", 1, miss.is_null() as i64);

        // strtol 家族
        let s = CString::new("123abc").unwrap();
        let mut end: *mut c_char = ptr::null_mut();
        let v = strtol(s.as_ptr(), &mut end as *mut *mut c_char, 10);
        check_i64("strtol value", 123, v as i64);
        check("strtol endptr", "abc", &CStr::from_ptr(end).to_string_lossy());

        let s = CString::new("0x1f").unwrap();
        let mut end: *mut c_char = ptr::null_mut();
        check_i64("strtol hex base0", 31, strtol(s.as_ptr(), &mut end as *mut *mut c_char, 0) as i64);
        let s = CString::new("-2147483649").unwrap();
        check_i64("strtoll wide", -2147483649, strtoll(s.as_ptr(), ptr::null_mut(), 10) as i64);

        let s = CString::new("999999999999999999999999999").unwrap();
        *__errno_location() = 0;
        let v = strtol(s.as_ptr(), ptr::null_mut(), 10);
        check_i64("strtol overflow saturates", c_long::MAX as i64, v as i64);
        check_i64("strtol overflow errno", 34, *__errno_location() as i64);

        let s = CString::new("-1").unwrap();
        check_i64("strtoul -1", -1i64, strtoul(s.as_ptr(), ptr::null_mut(), 10) as i64);
        let s = CString::new("18446744073709551615").unwrap();
        check_i64("strtoull max", -1i64, strtoull(s.as_ptr(), ptr::null_mut(), 10) as i64);

        let s = CString::new("  -42xyz").unwrap();
        check_i64("atoi", -42, atoi(s.as_ptr()) as i64);
        check_i64("abs", 42, abs(-42) as i64);
    }
}

fn scanf_and_time() {
    unsafe {
        // 基本提取
        let fmt = CString::new("%d %s %lf").unwrap();
        let mut i: c_int = 0;
        let mut s = [0u8; 32];
        let mut d: f64 = 0.0;
        let n = sscanf(
            CString::new("42 hello 3.5").unwrap().as_ptr(),
            fmt.as_ptr(),
            &mut i as *mut c_int,
            s.as_mut_ptr() as *mut c_char,
            &mut d as *mut f64,
        );
        check_i64("sscanf count", 3, n as i64);
        check_i64("sscanf int", 42, i as i64);
        check("sscanf str", "hello", &String::from_utf8_lossy(&s[..5]));
        check_i64("sscanf double bits", 0x400C000000000000u64 as i64, d.to_bits() as i64);

        // 数值前缀只消费合法部分，剩余留给下一个转换（pushback）
        let fmt = CString::new("%d%s").unwrap();
        let mut v: c_int = 0;
        let mut tail = [0u8; 16];
        let n = sscanf(
            CString::new("12ab").unwrap().as_ptr(),
            fmt.as_ptr(),
            &mut v as *mut c_int,
            tail.as_mut_ptr() as *mut c_char,
        );
        check_i64("sscanf prefix count", 2, n as i64);
        check_i64("sscanf prefix value", 12, v as i64);
        check("sscanf prefix tail", "ab", &String::from_utf8_lossy(&tail[..2]));

        // %i 自动进制 / %x
        let mut v: c_int = 0;
        sscanf(CString::new("0x1f").unwrap().as_ptr(), c"%i".as_ptr(), &mut v as *mut c_int);
        check_i64("sscanf %i hex", 31, v as i64);
        let mut v: c_uint = 0;
        sscanf(CString::new("ff").unwrap().as_ptr(), c"%x".as_ptr(), &mut v as *mut c_uint);
        check_i64("sscanf %x", 255, v as i64);

        // %[ 扫描集（含取反）
        let fmt = CString::new("%[a-z]%d").unwrap();
        let mut word = [0u8; 16];
        let mut num: c_int = 0;
        let n = sscanf(
            CString::new("abc123").unwrap().as_ptr(),
            fmt.as_ptr(),
            word.as_mut_ptr() as *mut c_char,
            &mut num as *mut c_int,
        );
        check_i64("sscanf scanset count", 2, n as i64);
        check("sscanf scanset word", "abc", &String::from_utf8_lossy(&word[..3]));
        check_i64("sscanf scanset num", 123, num as i64);

        let mut a = [0u8; 8];
        let mut b = [0u8; 8];
        sscanf(
            CString::new("a,b").unwrap().as_ptr(),
            c"%[^,],%s".as_ptr(),
            a.as_mut_ptr() as *mut c_char,
            b.as_mut_ptr() as *mut c_char,
        );
        check("sscanf negated set a", "a", &String::from_utf8_lossy(&a[..1]));
        check("sscanf negated set b", "b", &String::from_utf8_lossy(&b[..1]));

        // 赋值抑制 + %n
        let mut v: c_int = 0;
        let mut used: c_int = -1;
        let n = sscanf(
            CString::new("7 8").unwrap().as_ptr(),
            c"%*d %d%n".as_ptr(),
            &mut v as *mut c_int,
            &mut used as *mut c_int,
        );
        check_i64("sscanf suppress count", 1, n as i64);
        check_i64("sscanf suppress value", 8, v as i64);
        check_i64("sscanf %n", 3, used as i64);

        // fscanf（FILE*）
        let fp = tmpfile();
        check_i64("tmpfile non-null", 1, (!fp.is_null()) as i64);
        if !fp.is_null() {
            // 缓冲区起点处的 pushback（没有已读字节可回退）也必须生效。
            check_i64("ungetc before read", 'X' as i64, ungetc('X' as c_int, fp) as i64);
            check_i64("fgetc after pre-read ungetc", 'X' as i64, fgetc(fp) as i64);

            let text = b"11 22\n";
            fwrite(text.as_ptr() as *const c_void, 1, text.len(), fp);
            rewind(fp);
            let mut x: c_int = 0;
            let mut y: c_int = 0;
            let n = fscanf(fp, c"%d %d".as_ptr(), &mut x as *mut c_int, &mut y as *mut c_int);
            check_i64("fscanf count", 2, n as i64);
            check_i64("fscanf x", 11, x as i64);
            check_i64("fscanf y", 22, y as i64);

            // fgetpos / fsetpos 往返
            let mut pos: c_long = 0;
            check_i64("fgetpos", 0, fgetpos(fp, &mut pos) as i64);
            let mut probe: c_int = 0;
            fread(&mut probe as *mut c_int as *mut c_void, 1, 1, fp);
            check_i64("fsetpos", 0, fsetpos(fp, &pos) as i64);
            let mut again: c_int = 0;
            let got = fread(&mut again as *mut c_int as *mut c_void, 1, 1, fp);
            check_i64("fsetpos read byte", 1, got as i64);
            check_i64("fsetpos byte value", '\n' as i64, again as i64);
            check_i64("fclose tmpfile", 0, fclose(fp) as i64);
        }

        // strptime / strftime 往返
        let mut tm: CTm = std::mem::zeroed();
        let end = strptime(
            CString::new("2024-03-05 12:34:56").unwrap().as_ptr(),
            c"%Y-%m-%d %H:%M:%S".as_ptr(),
            &mut tm,
        );
        check_i64("strptime returns", 1, (!end.is_null()) as i64);
        check_i64("strptime year", 124, tm.tm_year as i64);
        check_i64("strptime month", 2, tm.tm_mon as i64);
        check_i64("strptime day", 5, tm.tm_mday as i64);
        check_i64("strptime hour", 12, tm.tm_hour as i64);
        check_i64("strptime min", 34, tm.tm_min as i64);
        check_i64("strptime sec", 56, tm.tm_sec as i64);

        tm.tm_wday = 2; // 2024-03-05 is Tuesday
        tm.tm_gmtoff = 0;
        tm.tm_zone = ptr::null();
        let mut out = [0u8; 64];
        let n = strftime(
            out.as_mut_ptr() as *mut c_char,
            out.len(),
            c"%Y-%m-%d %H:%M:%S %a".as_ptr(),
            &tm,
        );
        check_i64("strftime length", 23, n as i64);
        check(
            "strftime text",
            "2024-03-05 12:34:56 Tue",
            &String::from_utf8_lossy(&out[..n]),
        );
        // 宽字符 scanf / printf（C locale：一字节一字符）
        let mut wi: c_int = 0;
        let mut wout_buf = [0u32; 8];
        let wn = swscanf(
            [52u32, 50, 32, 104, 105, 0].as_ptr(),
            [37u32, 100, 32, 37, 108, 115, 0].as_ptr(),
            &mut wi as *mut c_int,
            wout_buf.as_mut_ptr(),
        );
        check_i64("swscanf count", 2, wn as i64);
        check_i64("swscanf int", 42, wi as i64);
        check(
            "swscanf wide string",
            "hi",
            &String::from_utf8_lossy(&wout_buf[..2].iter().map(|&c| c as u8).collect::<Vec<u8>>()),
        );

        let mut fmt_w = [0u32; 16];
        for (i, ch) in "%d %ls %lc".chars().enumerate() {
            fmt_w[i] = ch as u32;
        }
        let wtext: [u32; 3] = [111, 107, 0]; // "ok"
        let mut pbuf = [0u32; 32];
        let pn = swprintf(
            pbuf.as_mut_ptr(),
            pbuf.len(),
            fmt_w.as_ptr(),
            7i32,
            wtext.as_ptr(),
            'A' as c_uint,
        );
        check_i64("swprintf length", 6, pn as i64);
        unsafe {
            let actual: String = (0..6).map(|i| pbuf[i] as u8 as char).collect();
            check("swprintf exact", "7 ok A", &actual);
        }
    }
}

fn strtod_bits() {
    unsafe {
        let mut end: *mut c_char = ptr::null_mut();
        let s01 = c"0.1";
        let v = strtod(s01.as_ptr(), &mut end);
        check_i64("strtod 0.1 bits", 0.1f64.to_bits() as i64, v.to_bits() as i64);
        check_i64("strtod 0.1 end", 3, (end as usize - s01.as_ptr() as usize) as i64);

        let v = strtod(c"1.7976931348623157e308".as_ptr(), ptr::null_mut());
        check_i64("strtod DBL_MAX", f64::MAX.to_bits() as i64, v.to_bits() as i64);

        let v = strtod(c"0x1.8p1".as_ptr(), ptr::null_mut());
        check_i64("strtod hex float", 3.0f64.to_bits() as i64, v.to_bits() as i64);

        let v = strtod(c"infinity".as_ptr(), ptr::null_mut());
        check_i64("strtod infinity", 1, v.is_infinite() as i64);
        let v = strtod(c"nan".as_ptr(), ptr::null_mut());
        check_i64("strtod nan", 1, v.is_nan() as i64);

        *__errno_location() = 0;
        let v = strtod(c"1e309".as_ptr(), ptr::null_mut());
        check_i64("strtod overflow inf", 1, v.is_infinite() as i64);
        check_i64("strtod overflow ERANGE", 34, *__errno_location() as i64);

        *__errno_location() = 0;
        let v = strtof(c"1e40".as_ptr(), ptr::null_mut());
        check_i64("strtof overflow inf", 1, v.is_infinite() as i64);
        check_i64("strtof overflow ERANGE", 34, *__errno_location() as i64);

        // 半偶舍入边界：2.5 与 3.5 的二进制表示不同，但十进制 2.5 精确。
        let v = strtod(c"9007199254740993".as_ptr(), ptr::null_mut());
        check_i64("strtod 2^53+1 rounds to even", (9007199254740992.0f64).to_bits() as i64, v.to_bits() as i64);
    }
}

fn setjmp_bits() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // setjmp/longjmp 会把 longjmp 前修改过的**寄存器**局部量还原，因此计数器
    // 必须放内存（static），这也是 C 里要求 volatile 的同一原因。
    static HITS: AtomicUsize = AtomicUsize::new(0);
    static HITS2: AtomicUsize = AtomicUsize::new(0);
    static SENTERED: AtomicUsize = AtomicUsize::new(0);

    unsafe {
        // jmp_buf 是 104 字节（6 regs + rsp/rip + sigset_t + savemask）。
        let mut buf = [0u64; 13];
        let env = buf.as_mut_ptr() as *mut u8;
        let r = setjmp(env);
        if r == 0 {
            longjmp(env, 7);
        }
        HITS.fetch_add(1, Ordering::SeqCst);
        check_i64("setjmp/longjmp value", 7, r as i64);
        check_i64("setjmp/longjmp resumed once", 1, HITS.load(Ordering::SeqCst) as i64);

        // longjmp(env, 0) 必须变成 1
        let mut buf2 = [0u64; 13];
        let env2 = buf2.as_mut_ptr() as *mut u8;
        let r2 = setjmp(env2);
        if r2 == 0 {
            longjmp(env2, 0);
        }
        HITS2.fetch_add(1, Ordering::SeqCst);
        check_i64("longjmp(0) becomes 1", 1, r2 as i64);
        check_i64("longjmp(0) resumed once", 1, HITS2.load(Ordering::SeqCst) as i64);

        // sigsetjmp/siglongjmp 恢复信号掩码：阻塞 SIGUSR1 后保存，解除后跳回。
        let mut mask = [0u64; 4];
        mask[0] = 1u64 << (10 - 1); // SIGUSR1 = 10
        check_i64("sigprocmask block SIGUSR1", 0,
            sigprocmask(0 /* SIG_BLOCK */, mask.as_ptr(), ptr::null_mut()) as i64);
        let mut sbuf = [0u64; 13];
        let senv = sbuf.as_mut_ptr() as *mut u8;
        if sigsetjmp(senv, 1) == 0 {
            SENTERED.fetch_add(1, Ordering::SeqCst);
            check_i64("sigprocmask unblock SIGUSR1", 0,
                sigprocmask(1 /* SIG_UNBLOCK */, mask.as_ptr(), ptr::null_mut()) as i64);
            siglongjmp(senv, 3);
        }
        let mut cur = [0u64; 4];
        check_i64("sigprocmask read mask", 0,
            sigprocmask(0, ptr::null(), cur.as_mut_ptr()) as i64);
        check_i64("sigsetjmp entered once", 1, SENTERED.load(Ordering::SeqCst) as i64);
        check_i64("siglongjmp restored SIGUSR1 block", 1,
            ((cur[0] >> (10 - 1)) & 1) as i64);
        check_i64("sigprocmask unblock cleanup", 0,
            sigprocmask(1, mask.as_ptr(), ptr::null_mut()) as i64);
    }
}

fn unicode_and_tz() {
    unsafe {
        // ---- C.UTF-8：多字节/宽字符/分类/宽度 ----
        let old = setlocale(6 /* LC_ALL */, c"".as_ptr());
        check_i64("setlocale initial", 1, (!old.is_null()) as i64);
        let loc = setlocale(6, c"C.UTF-8".as_ptr());
        check_i64("setlocale C.UTF-8", 1, (!loc.is_null()) as i64);

        let zh = [0xE4u8, 0xB8, 0xAD]; // U+4E2D 中
        let mut wc: u32 = 0;
        let mut st = [0u32; 2];
        let n = mbrtowc(&mut wc, zh.as_ptr() as *const c_char, 3, st.as_mut_ptr() as *mut c_void);
        check_i64("utf8 mbrtowc len", 3, n as i64);
        check_i64("utf8 mbrtowc cp", 0x4E2D, wc as i64);

        let mut out = [0u8; 8];
        let n = wcrtomb(out.as_mut_ptr() as *mut c_char, 0x4E2D, st.as_mut_ptr() as *mut c_void);
        check_i64("utf8 wcrtomb len", 3, n as i64);
        check_i64("utf8 wcrtomb bytes", 0xADB8E4, (out[0] as i64) | ((out[1] as i64) << 8) | ((out[2] as i64) << 16));

        check_i64("utf8 iswalpha CJK", 1, iswalpha(0x4E2D) as i64);
        check_i64("utf8 iswalpha latin", 1, iswalpha('A' as u32) as i64);
        check_i64("utf8 towupper", 'A' as i64, towupper('a' as u32) as i64);
        check_i64("utf8 wcwidth CJK", 2, wcwidth(0x4E2D) as i64);
        check_i64("utf8 wcwidth ascii", 1, wcwidth('A' as u32) as i64);

        // UTF-8 的 %ls 输出
        let wzh: [u32; 2] = [0x4E2D, 0];
        let fmt: [u32; 4] = [37, 108, 115, 0]; // "%ls"
        let mut wbuf = [0u32; 8];
        let r = swprintf(wbuf.as_mut_ptr(), wbuf.len(), fmt.as_ptr(), wzh.as_ptr());
        check_i64("utf8 swprintf len", 1, r as i64);
        check_i64("utf8 swprintf cp", 0x4E2D, wbuf[0] as i64);

        // 非法序列：surrogate 的 UTF-8 编码 ED A0 80
        let bad = [0xEDu8, 0xA0, 0x80];
        *__errno_location() = 0;
        let n = mbrtowc(&mut wc, bad.as_ptr() as *const c_char, 3, st.as_mut_ptr() as *mut c_void);
        check_i64("utf8 surrogate rejected", (-1i64) as i64, n as i64);
        check_i64("utf8 surrogate errno EILSEQ", 84, *__errno_location() as i64);

        // 切回 C locale：一字节一字符
        let back = setlocale(6, c"C".as_ptr());
        check_i64("setlocale back C", 1, (!back.is_null()) as i64);
        let n = mbrtowc(&mut wc, zh.as_ptr() as *const c_char, 1, st.as_mut_ptr() as *mut c_void);
        check_i64("C locale byte", 1, n as i64);
        check_i64("C locale byte cp", 0xE4, wc as i64);

        // ---- TZ：POSIX 规则（EST5EDT） ----
        setenv(c"TZ".as_ptr(), c"EST5EDT,M3.2.0,M11.1.0".as_ptr(), 1);
        tzset();
        let t: i64 = 1700000000; // 2023-11-14T22:13:20Z（EST）
        let mut tm: CTm = std::mem::zeroed();
        let r = localtime_r(&t, &mut tm);
        check_i64("tz localtime_r", 1, (!r.is_null()) as i64);
        check_i64("tz EST offset", -18000, tm.tm_gmtoff);
        check_i64("tz EST hour", 17, tm.tm_hour as i64);
        check(
            "tz EST zone",
            "EST",
            &CStr::from_ptr(tm.tm_zone).to_string_lossy(),
        );

        // 夏季（2023-07-01T12:00:00Z）应为 EDT（-4h）
        let summer: i64 = 1688212800;
        let r = localtime_r(&summer, &mut tm);
        check_i64("tz summer localtime_r", 1, (!r.is_null()) as i64);
        check_i64("tz EDT offset", -14400, tm.tm_gmtoff);
        check_i64("tz EDT isdst", 1, tm.tm_isdst as i64);
        check(
            "tz EDT zone",
            "EDT",
            &CStr::from_ptr(tm.tm_zone).to_string_lossy(),
        );

        // TZ 数字偏移：UTC-8 表示 UTC+8（POSIX 符号）
        setenv(c"TZ".as_ptr(), c"UTC-8".as_ptr(), 1);
        tzset();
        let r = localtime_r(&t, &mut tm);
        check_i64("tz UTC+8 localtime_r", 1, (!r.is_null()) as i64);
        check_i64("tz UTC+8 offset", 28800, tm.tm_gmtoff);
        check_i64("tz UTC+8 hour", 6, tm.tm_hour as i64);

        // IANA 时区文件（镜像 /System/share/zoneinfo）：TZif 解析
        setenv(c"TZ".as_ptr(), c"Asia/Shanghai".as_ptr(), 1);
        tzset();
        let r = localtime_r(&t, &mut tm);
        check_i64("tz Shanghai localtime_r", 1, (!r.is_null()) as i64);
        check_i64("tz Shanghai offset", 28800, tm.tm_gmtoff);
        check_i64("tz Shanghai hour", 6, tm.tm_hour as i64);
        check(
            "tz Shanghai zone",
            "CST",
            &CStr::from_ptr(tm.tm_zone).to_string_lossy(),
        );

        setenv(c"TZ".as_ptr(), c"America/New_York".as_ptr(), 1);
        tzset();
        let r = localtime_r(&summer, &mut tm);
        check_i64("tz NY summer localtime_r", 1, (!r.is_null()) as i64);
        check_i64("tz NY summer offset", -14400, tm.tm_gmtoff);
        check_i64("tz NY summer isdst", 1, tm.tm_isdst as i64);
        check(
            "tz NY summer zone",
            "EDT",
            &CStr::from_ptr(tm.tm_zone).to_string_lossy(),
        );

        setenv(c"TZ".as_ptr(), c"UTC".as_ptr(), 1);
        tzset();
    }
}

fn main() {
    printf_family();
    stdlib_bits();
    stdio_files();
    scanf_and_time();
    strtod_bits();
    unicode_and_tz();
    setjmp_bits();

    unsafe {
        if FAILURES == 0 {
            printf(CString::new("cstdiotest: all ok\n").unwrap().as_ptr());
            std::process::exit(0);
        } else {
            let msg = format!("cstdiotest: FAILED ({})\n", FAILURES);
            c_write(2, msg.as_bytes());
            std::process::exit(1);
        }
    }
}
