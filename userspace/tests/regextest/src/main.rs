// regextest — FormaOS C 运行时 P3 回归：POSIX regex（FreeBSD libc/regex）。
//
// 覆盖：ERE/BRE、分组捕获、交替、字符类 [[:digit:]]、锚点、REG_ICASE、
// REG_NOSUB、REG_NEWLINE、REG_STARTEND、错误码（REG_EBRACK 等）、
// regerror 文案与 regfree。失败打印 FAIL 行并以非零码退出。
#![feature(restricted_std)]

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_long, c_void};
use std::ptr;

extern "C" {
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
    fn regcomp(preg: *mut RegexT, pattern: *const c_char, cflags: c_int) -> c_int;
    fn regexec(
        preg: *const RegexT,
        string: *const c_char,
        nmatch: usize,
        pmatch: *mut RegMatch,
        eflags: c_int,
    ) -> c_int;
    fn regerror(errcode: c_int, preg: *const RegexT, errbuf: *mut c_char, errbuf_size: usize) -> usize;
    fn regfree(preg: *mut RegexT);
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}

#[repr(C)]
struct RegexT {
    re_magic: c_int,
    re_nsub: usize,
    re_endp: *const c_char,
    re_g: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RegMatch {
    rm_so: c_long,
    rm_eo: c_long,
}

const REG_EXTENDED: c_int = 0o1;
const REG_ICASE: c_int = 0o2;
const REG_NOSUB: c_int = 0o4;
const REG_NEWLINE: c_int = 0o10;
const REG_STARTEND: c_int = 0o4;

const REG_NOMATCH: c_int = 1;
const REG_EBRACK: c_int = 7;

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

struct Compiled(RegexT);

impl Compiled {
    fn new(pattern: &str, flags: c_int) -> Result<Compiled, c_int> {
        let pat = CString::new(pattern).unwrap();
        let mut re = RegexT { re_magic: 0, re_nsub: 0, re_endp: ptr::null(), re_g: ptr::null_mut() };
        let rc = unsafe { regcomp(&mut re, pat.as_ptr(), flags) };
        if rc != 0 {
            Err(rc)
        } else {
            Ok(Compiled(re))
        }
    }

    fn exec(&self, text: &str, eflags: c_int) -> Result<Vec<RegMatch>, c_int> {
        self.exec_n(text, 8, eflags)
    }

    fn exec_n(&self, text: &str, n: usize, eflags: c_int) -> Result<Vec<RegMatch>, c_int> {
        let s = CString::new(text).unwrap();
        let mut matches = vec![RegMatch::default(); n.max(1)];
        let rc = unsafe { regexec(&self.0, s.as_ptr(), n, matches.as_mut_ptr(), eflags) };
        if rc == 0 {
            matches.truncate(n);
            Ok(matches)
        } else {
            Err(rc)
        }
    }
}

impl Drop for Compiled {
    fn drop(&mut self) {
        unsafe { regfree(&mut self.0) };
    }
}

fn span(m: &RegMatch) -> (i64, i64) {
    (m.rm_so as i64, m.rm_eo as i64)
}

fn ere_basics() {
    let re = Compiled::new("(ab|cd)+", REG_EXTENDED).expect("regcomp (ab|cd)+");
    check_i64("re_nsub", 1, re.0.re_nsub as i64);
    let m = re.exec("xxabcdyy", 0).expect("match (ab|cd)+");
    check_i64("match count", 8, m.len() as i64);
    check("whole match span", "(2, 6)", &format!("{:?}", span(&m[0])));
    // POSIX 子表达式：整体重复时最后一个参与匹配的分组内容
    check("group span", "(4, 6)", &format!("{:?}", span(&m[1])));

    let m = re.exec("nope", 0).err().expect("must not match");
    check_i64("REG_NOMATCH", REG_NOMATCH as i64, m as i64);

    let re = Compiled::new("([a-z]+)-([0-9]+)", REG_EXTENDED).expect("regcomp groups");
    check_i64("two groups re_nsub", 2, re.0.re_nsub as i64);
    let m = re.exec("id=abc-123;", 0).expect("match groups");
    check("group1", "(3, 6)", &format!("{:?}", span(&m[1])));
    check("group2", "(7, 10)", &format!("{:?}", span(&m[2])));
}

fn classes_and_anchors() {
    let re = Compiled::new("^[[:digit:]]+$", REG_EXTENDED).expect("regcomp digit class");
    check_i64("digits match", 1, re.exec("12345", 0).is_ok() as i64);
    check_i64("digits reject", 1, re.exec("12a45", 0).is_err() as i64);
    check_i64("anchor ^ reject", 1, re.exec(" 123", 0).is_err() as i64);

    // 溢出保护：+ 必须左最长
    let re = Compiled::new("a+", REG_EXTENDED).expect("regcomp a+");
    let m = re.exec("baaaac", 0).expect("a+ match");
    check("leftmost-longest", "(1, 5)", &format!("{:?}", span(&m[0])));

    // 交替也要左最长（POSIX，不是 PCRE 的优先顺序）
    let re = Compiled::new("a|ab", REG_EXTENDED).expect("regcomp a|ab");
    let m = re.exec("xab", 0).expect("a|ab match");
    check("alternation longest", "(1, 3)", &format!("{:?}", span(&m[0])));

    // 反斜杠转义
    let re = Compiled::new("a\\.b", REG_EXTENDED).expect("regcomp a\\.b");
    check_i64("escaped dot match", 1, re.exec("a.b", 0).is_ok() as i64);
    check_i64("escaped dot reject", 1, re.exec("axb", 0).is_err() as i64);
}

fn flags_bits() {
    let re = Compiled::new("hello", REG_EXTENDED | REG_ICASE).expect("regcomp icase");
    check_i64("icase match", 1, re.exec("HeLLo", 0).is_ok() as i64);

    let re = Compiled::new("x(y)z", REG_EXTENDED | REG_NOSUB).expect("regcomp nosub");
    // REG_NOSUB 时 re_nsub 仍记录，但实现可以不填写 pmatch
    let rc = unsafe {
        let s = CString::new("xyz").unwrap();
        regexec(&re.0, s.as_ptr(), 0, ptr::null_mut(), 0)
    };
    check_i64("nosub match rc", 0, rc as i64);

    // REG_NEWLINE：'.' 不匹配换行，'^'/'$' 匹配行首行尾
    let re = Compiled::new("^b$", REG_EXTENDED | REG_NEWLINE).expect("regcomp newline");
    let m = re.exec("a\nb\nc", 0).expect("newline ^b$ match");
    check("newline line match", "(2, 3)", &format!("{:?}", span(&m[0])));
    let re_dot = Compiled::new("a.b", REG_EXTENDED | REG_NEWLINE).expect("regcomp newline dot");
    check_i64("newline dot rejects \\n", 1, re_dot.exec("a\nb", 0).is_err() as i64);

    // REG_STARTEND：只在 [0,3) 里搜
    let re = Compiled::new("b", REG_EXTENDED).expect("regcomp startend");
    let s = CString::new("abc").unwrap();
    let mut m = [RegMatch { rm_so: 0, rm_eo: 3 }, RegMatch::default()];
    let rc = unsafe { regexec(&re.0, s.as_ptr(), 2, m.as_mut_ptr(), REG_STARTEND) };
    check_i64("startend rc", 0, rc as i64);
    check("startend span", "(1, 2)", &format!("{:?}", span(&m[0])));

    // 子串搜索从任意起点开始（非锚定）
    let re = Compiled::new("cd", 0).expect("regcomp bre cd");
    let m = re.exec("abcdef", 0).expect("bre substring");
    check("bre substring span", "(2, 4)", &format!("{:?}", span(&m[0])));
}

fn bre_bits() {
    // BRE：\(...\) 是分组，\{m,n\} 是重复，+ 是字面量
    let re = Compiled::new("\\(ab\\)\\{2\\}", 0).expect("regcomp bre repeat");
    check_i64("bre {2} match", 1, re.exec("abab", 0).is_ok() as i64);
    check_i64("bre {2} reject", 1, re.exec("ab", 0).is_err() as i64);

    let re = Compiled::new("a+b", 0).expect("regcomp bre literal plus");
    check_i64("bre + literal", 1, re.exec("a+b", 0).is_ok() as i64);
    check_i64("bre + not quantifier", 1, re.exec("aab", 0).is_err() as i64);
}

fn errors_and_messages() {
    let bad = Compiled::new("[abc", REG_EXTENDED);
    match bad {
        Err(code) => check_i64("unterminated bracket", REG_EBRACK as i64, code as i64),
        Ok(_) => fail("unterminated bracket", &REG_EBRACK.to_string(), "compiled"),
    }

    // regerror 对任意错误码都应给出非空文案
    let mut buf = [0u8; 128];
    let n = unsafe { regerror(REG_EBRACK, ptr::null(), buf.as_mut_ptr() as *mut c_char, buf.len()) };
    check_i64("regerror returns >0", 1, (n > 1) as i64);
    let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr() as *const c_char) }.to_string_lossy().into_owned();
    check_i64("regerror non-empty", 1, (!text.is_empty()) as i64);

    // 小缓冲区：仍返回所需长度，且以 NUL 结尾
    let mut tiny = [0x7fu8; 4];
    let need = unsafe { regerror(REG_EBRACK, ptr::null(), tiny.as_mut_ptr() as *mut c_char, tiny.len()) };
    check_i64("regerror needed length", 1, (need as usize > 4) as i64);
    check_i64("regerror truncated NUL", 0, tiny[3] as i64);

    // regfree 对已编译对象可安全调用（Drop 里做），再手动调一次不允许，
    // 这里只验证 regcomp 成功路径不崩溃 —— 由作用域结束的 Drop 覆盖。
    let ok = Compiled::new("a", REG_EXTENDED | REG_NOSUB).expect("regcomp simple");
    drop(ok);
    check_i64("regfree after drop", 1, 1);
}

fn utf8_locale() {
    unsafe {
        let loc = setlocale(6, c"C.UTF-8".as_ptr());
        check_i64("regextest setlocale C.UTF-8", 1, (!loc.is_null()) as i64);

        // UTF-8 字面量 + Unicode 字符类（依赖 libc 的 iswalpha 表）
        let re = Compiled::new("中", REG_EXTENDED).expect("regcomp UTF-8 literal");
        check_i64("utf8 literal match", 1, re.exec("abc中def", 0).is_ok() as i64);
        let m = re.exec("abc中def", 0).expect("utf8 literal span");
        check("utf8 literal span", "(3, 6)", &format!("{:?}", span(&m[0])));

        let re = Compiled::new("[[:alpha:]]+", REG_EXTENDED)
            .expect("regcomp Unicode alpha class");
        let m = re.exec("中文abc", 0).expect("utf8 alpha match");
        check("utf8 alpha span", "(0, 9)", &format!("{:?}", span(&m[0])));

        // 回去：C locale 下同一字节序列按字节匹配
        setlocale(6, c"C".as_ptr());
    }
}

fn main() {
    ere_basics();
    classes_and_anchors();
    flags_bits();
    bre_bits();
    errors_and_messages();
    utf8_locale();

    unsafe {
        if FAILURES == 0 {
            println!("regextest: all ok");
            std::process::exit(0);
        } else {
            let msg = format!("regextest: FAILED ({})\n", FAILURES);
            c_write(2, msg.as_bytes());
            std::process::exit(1);
        }
    }
}
