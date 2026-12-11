// localetest — FormaOS locale 回归（setlocale / localeconv / nl_langinfo /
// strftime / strcoll / strxfrm / newlocale）。
//
// 锁定三类行为：
//   P1 分类 locale：LC_ALL/LC_<cat>/LANG 环境解析、混合分类、复合串往返、
//      不支持的 locale 返回 NULL 且不改状态；
//   P2 镜像数据：de/fr/ja/zh 的月份、日期格式、数字/货币分隔符；
//   P3 排序：UCA(DUCET) 的 root 顺序 + sv/da/es tailoring、strxfrm 键序。
//
// 失败打印 FAIL 行并以非零码退出；全通过打印 "localetest: all ok"。
#![feature(restricted_std)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

const LC_CTYPE: c_int = 0;
const LC_NUMERIC: c_int = 1;
const LC_TIME: c_int = 2;
const LC_COLLATE: c_int = 3;
const LC_MONETARY: c_int = 4;
const LC_MESSAGES: c_int = 5;
const LC_ALL: c_int = 6;

const CODESET: c_int = 0;
const D_T_FMT: c_int = 1;
const D_FMT: c_int = 2;
const T_FMT: c_int = 3;
const AM_STR: c_int = 5;
const PM_STR: c_int = 6;
const DAY_1: c_int = 7;
const MON_1: c_int = 21;
const MON_3: c_int = 23;
const RADIXCHAR: c_int = 50;
const THOUSEP: c_int = 51;

const LC_TIME_MASK: c_int = 1 << 2;
const LC_ALL_MASK: c_int = 0x1fff;

#[repr(C)]
struct Lconv {
    decimal_point: *mut c_char,
    thousands_sep: *mut c_char,
    grouping: *mut c_char,
    int_curr_symbol: *mut c_char,
    currency_symbol: *mut c_char,
    mon_decimal_point: *mut c_char,
    mon_thousands_sep: *mut c_char,
    mon_grouping: *mut c_char,
    positive_sign: *mut c_char,
    negative_sign: *mut c_char,
    int_frac_digits: i8,
    frac_digits: i8,
    p_cs_precedes: i8,
    p_sep_by_space: i8,
    n_cs_precedes: i8,
    n_sep_by_space: i8,
    p_sign_posn: i8,
    n_sign_posn: i8,
    int_p_cs_precedes: i8,
    int_p_sep_by_space: i8,
    int_n_cs_precedes: i8,
    int_n_sep_by_space: i8,
    int_p_sign_posn: i8,
    int_n_sign_posn: i8,
}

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
    tm_gmtoff: i64,
    tm_zone: *const c_char,
}

extern "C" {
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;

    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
    fn localeconv() -> *mut Lconv;
    fn nl_langinfo(item: c_int) -> *mut c_char;
    fn nl_langinfo_l(item: c_int, loc: *mut c_void) -> *mut c_char;
    fn newlocale(mask: c_int, name: *const c_char, base: *mut c_void) -> *mut c_void;
    fn uselocale(loc: *mut c_void) -> *mut c_void;
    fn freelocale(loc: *mut c_void);

    fn strcoll(a: *const c_char, b: *const c_char) -> c_int;
    fn strxfrm(dst: *mut c_char, src: *const c_char, n: usize) -> usize;
    fn wcscoll(a: *const i32, b: *const i32) -> c_int;
    fn wcsxfrm(dst: *mut i32, src: *const i32, n: usize) -> usize;

    fn snprintf(buf: *mut c_char, n: usize, fmt: *const c_char, ...) -> c_int;
    fn strftime(buf: *mut c_char, n: usize, fmt: *const c_char, tm: *const CTm) -> usize;
    fn strptime(s: *const c_char, fmt: *const c_char, tm: *mut CTm) -> *mut c_char;
    fn strtod(s: *const c_char, end: *mut *mut c_char) -> f64;
    fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    fn __formaos_mb_cur_max() -> c_int;
}

static mut FAILURES: u32 = 0;

fn fail(what: &str, expected: &str, got: &str) {
    unsafe { FAILURES += 1 };
    let msg = format!("FAIL {}: expected {:?} got {:?}\n", what, expected, got);
    unsafe {
        let _ = write(2, msg.as_ptr() as *const c_void, msg.len());
    }
}

fn check(what: &str, expected: &str, got: &str) {
    if expected != got {
        fail(what, expected, got);
    }
}

fn check_int(what: &str, expected: i64, got: i64) {
    if expected != got {
        fail(what, &expected.to_string(), &got.to_string());
    }
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

unsafe fn s(p: *const c_char) -> String {
    if p.is_null() {
        return "<null>".to_string();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

unsafe fn set(category: c_int, name: &str) -> Option<String> {
    let p = setlocale(category, c(name).as_ptr());
    if p.is_null() { None } else { Some(s(p)) }
}

unsafe fn query(category: c_int) -> Option<String> {
    let p = setlocale(category, ptr::null());
    if p.is_null() { None } else { Some(s(p)) }
}

unsafe fn langinfo(item: c_int) -> String {
    s(nl_langinfo(item))
}

fn ord_sign(o: std::cmp::Ordering) -> i32 {
    match o {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

unsafe fn sign(v: c_int) -> i32 {
    if v < 0 { -1 } else if v > 0 { 1 } else { 0 }
}

unsafe fn cmp_pair(a: &str, b: &str) -> c_int {
    let ca = c(a);
    let cb = c(b);
    strcoll(ca.as_ptr(), cb.as_ptr())
}

unsafe fn xfrm_key(a: &str) -> Vec<u8> {
    let ca = c(a);
    let n = strxfrm(ptr::null_mut(), ca.as_ptr(), 0);
    let mut buf = vec![0u8; n + 1];
    let got = strxfrm(buf.as_mut_ptr() as *mut c_char, ca.as_ptr(), buf.len());
    assert_eq!(got, n, "strxfrm size mismatch");
    buf
}

unsafe fn check_coll(name: &str, a: &str, b: &str, expected: i32) {
    let got = sign(cmp_pair(a, b));
    if got != expected {
        fail(&format!("{} strcoll({:?},{:?})", name, a, b),
            &expected.to_string(), &got.to_string());
    }
    let ka = xfrm_key(a);
    let kb = xfrm_key(b);
    let k = ord_sign(ka.cmp(&kb));
    if k != expected {
        fail(&format!("{} strxfrm({:?},{:?})", name, a, b),
            &expected.to_string(), &k.to_string());
    }
    let wa: Vec<i32> = a.chars().map(|ch| ch as i32).chain([0]).collect();
    let wb: Vec<i32> = b.chars().map(|ch| ch as i32).chain([0]).collect();
    let w = sign(wcscoll(wa.as_ptr(), wb.as_ptr()));
    if w != expected {
        fail(&format!("{} wcscoll({:?},{:?})", name, a, b),
            &expected.to_string(), &w.to_string());
    }
    let wn = wcsxfrm(ptr::null_mut(), wa.as_ptr(), 0);
    let mut wka = vec![0i32; wn + 1];
    wcsxfrm(wka.as_mut_ptr(), wa.as_ptr(), wka.len());
    let wn2 = wcsxfrm(ptr::null_mut(), wb.as_ptr(), 0);
    let mut wkb = vec![0i32; wn2 + 1];
    wcsxfrm(wkb.as_mut_ptr(), wb.as_ptr(), wkb.len());
    let wk = ord_sign(wka[..wn].cmp(&wkb[..wn2]));
    if wk != expected {
        fail(&format!("{} wcsxfrm({:?},{:?})", name, a, b),
            &expected.to_string(), &wk.to_string());
    }
}

fn main() {
    unsafe {
        // ---- P1: 基本 setlocale / MB_CUR_MAX ----
        check("setlocale(C)", "C", &set(LC_ALL, "C").unwrap_or_default());
        check_int("MB_CUR_MAX(C)", 1, __formaos_mb_cur_max() as i64);
        check("setlocale(C.UTF-8)", "C.UTF-8", &set(LC_ALL, "C.UTF-8").unwrap_or_default());
        check_int("MB_CUR_MAX(C.UTF-8)", 4, __formaos_mb_cur_max() as i64);
        check_int("unsupported returns NULL", 1, if set(LC_ALL, "xx_YY.UTF-8").is_none() { 1 } else { 0 });
        check("unsupported keeps locale", "C.UTF-8", &query(LC_ALL).unwrap_or_default());

        // ---- P2: 镜像 locale 数据 ----
        check("setlocale(de)", "de_DE.UTF-8", &set(LC_ALL, "de_DE.UTF-8").unwrap_or_default());
        check("de codeset", "UTF-8", &langinfo(CODESET));
        check("de radix", ",", &langinfo(RADIXCHAR));
        check("de thousep", ".", &langinfo(THOUSEP));
        check("de MON_3", "März", &langinfo(MON_3));
        check("de DAY_1", "Sonntag", &langinfo(DAY_1));
        check("de D_FMT", "%d.%m.%Y", &langinfo(D_FMT));
        check("de AM", "AM", &langinfo(AM_STR));
        check("de PM", "PM", &langinfo(PM_STR));
        let lc = localeconv();
        check("de lconv radix", ",", &s((*lc).decimal_point));
        check("de lconv thousep", ".", &s((*lc).thousands_sep));
        check_int("de grouping", 3, *(*lc).grouping as i64);

        let mut buf = [0u8; 128];
        snprintf(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%.2f").as_ptr(), 1.5f64);
        check("de printf %.2f", "1,50", &s(buf.as_ptr() as *const c_char));

        check_int("de strtod comma", 1, if (strtod(c("1,5").as_ptr(), ptr::null_mut()) - 1.5).abs() < 1e-12 { 1 } else { 0 });

        let zone = c("UTC");
        let mut tm = CTm {
            tm_sec: 9, tm_min: 7, tm_hour: 13, tm_mday: 5, tm_mon: 2, tm_year: 124,
            tm_wday: 2, tm_yday: 64, tm_isdst: 0, tm_gmtoff: 0,
            tm_zone: zone.as_ptr(),
        };
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%B").as_ptr(), &tm);
        check("de strftime %B", "März", &s(buf.as_ptr() as *const c_char));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%A").as_ptr(), &tm);
        check("de strftime %A", "Dienstag", &s(buf.as_ptr() as *const c_char));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%x").as_ptr(), &tm);
        check("de strftime %x", "05.03.2024", &s(buf.as_ptr() as *const c_char));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%c").as_ptr(), &tm);
        check("de strftime %c", "Di 05 Mär 2024 13:07:09 UTC", &s(buf.as_ptr() as *const c_char));

        // strptime 用 locale 的月份名。
        let mut parsed = CTm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: -1,
            tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: ptr::null() };
        let r = strptime(c("März").as_ptr(), c("%B").as_ptr(), &mut parsed);
        check_int("de strptime %B", 2, if r.is_null() { -1 } else { parsed.tm_mon as i64 });

        // ---- 其它 locale ----
        set(LC_ALL, "fr_FR.UTF-8");
        check("fr radix", ",", &langinfo(RADIXCHAR));
        check("fr thousep U+202F", "\u{202f}", &langinfo(THOUSEP));
        check("fr MON_3", "mars", &langinfo(MON_3));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%x").as_ptr(), &tm);
        check("fr strftime %x", "05/03/2024", &s(buf.as_ptr() as *const c_char));

        set(LC_ALL, "ja_JP.UTF-8");
        check("ja MON_1", "1月", &langinfo(MON_1));
        check("ja AM", "午前", &langinfo(AM_STR));
        check("ja PM", "午後", &langinfo(PM_STR));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%x").as_ptr(), &tm);
        check("ja strftime %x", "2024年03月05日", &s(buf.as_ptr() as *const c_char));
        check_int("ja D_T_FMT contains 時", 1,
            if langinfo(D_T_FMT).contains('時') { 1 } else { 0 });

        set(LC_ALL, "zh_CN.UTF-8");
        check("zh MON_1", "一月", &langinfo(MON_1));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%x").as_ptr(), &tm);
        check("zh strftime %x", "2024年03月05日", &s(buf.as_ptr() as *const c_char));

        set(LC_ALL, "sv_SE.UTF-8");
        check("sv MON_3", "mars", &langinfo(MON_3));
        strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%x").as_ptr(), &tm);
        check("sv strftime %x", "2024-03-05", &s(buf.as_ptr() as *const c_char));

        // ---- P3: 排序 ----
        set(LC_ALL, "C");
        check_coll("C", "B", "a", -1);
        set(LC_ALL, "C.UTF-8");
        check_coll("C.UTF-8", "B", "a", -1);
        check_coll("C.UTF-8", "a", "B", 1);

        set(LC_ALL, "de_DE.UTF-8");
        check_coll("de", "a", "B", -1); // UCA: 小写 a < 大写 B（码位则相反）
        check_coll("de", "ä", "a", 1);
        check_coll("de", "ä", "b", -1);
        check_coll("de", "z", "ä", 1);

        set(LC_ALL, "sv_SE.UTF-8");
        check_coll("sv", "z", "å", -1);
        check_coll("sv", "å", "ä", -1);
        check_coll("sv", "ä", "ö", -1);

        set(LC_ALL, "da_DK.UTF-8");
        check_coll("da", "z", "æ", -1);
        check_coll("da", "æ", "ø", -1);
        check_coll("da", "ø", "å", -1);

        set(LC_ALL, "es_ES.UTF-8");
        check_coll("es", "n", "ñ", -1);
        check_coll("es", "ña", "nb", 1);

        set(LC_ALL, "ru_RU.UTF-8");
        check_coll("ru", "а", "б", -1);
        check_coll("ru", "А", "б", -1); // 大小写只在三级权重

        // ---- P1: 分类切换 / 环境变量 ----
        set(LC_ALL, "de_DE.UTF-8");
        check("cat set time", "ja_JP.UTF-8", &set(LC_TIME, "ja_JP.UTF-8").unwrap_or_default());
        check("cat time MON_1", "1月", &langinfo(MON_1));
        check("cat numeric unchanged", ",", &langinfo(RADIXCHAR));
        let composite = query(LC_ALL).unwrap_or_default();
        if !composite.contains("LC_TIME=ja_JP.UTF-8") || !composite.contains("LC_NUMERIC=de_DE.UTF-8") {
            fail("composite setlocale(LC_ALL,NULL)", "LC_TIME=ja_JP.UTF-8;LC_NUMERIC=de_DE.UTF-8", &composite);
        }
        // 复合串往返。
        check("composite roundtrip", &composite, &set(LC_ALL, &composite).unwrap_or_default());

        // 环境解析：LANG=de, LC_TIME=fr, LC_NUMERIC 未设 → 混合。
        setenv(c("LANG").as_ptr(), c("de_DE.UTF-8").as_ptr(), 1);
        setenv(c("LC_TIME").as_ptr(), c("fr_FR.UTF-8").as_ptr(), 1);
        setenv(c("LC_NUMERIC").as_ptr(), c("").as_ptr(), 1);
        setenv(c("LC_ALL").as_ptr(), c("").as_ptr(), 1);
        let env_all = set(LC_ALL, "").unwrap_or_default();
        if !env_all.contains("LC_TIME=fr_FR.UTF-8") || !env_all.contains("LC_NUMERIC=de_DE.UTF-8") {
            fail("env LC_TIME/LC_NUMERIC/LANG", "LC_TIME=fr;LC_NUMERIC=de", &env_all);
        }
        check("env time MON_3", "mars", &langinfo(MON_3));
        check("env numeric radix", ",", &langinfo(RADIXCHAR));
        // 无效环境值 → NULL。
        setenv(c("LC_TIME").as_ptr(), c("xx_YY.UTF-8").as_ptr(), 1);
        if set(LC_ALL, "").is_some() {
            fail("env invalid locale", "NULL", "non-null");
        }
        setenv(c("LC_TIME").as_ptr(), c("").as_ptr(), 1);

        // ---- xlocale 句柄 ----
        set(LC_ALL, "de_DE.UTF-8");
        let ja = newlocale(LC_ALL_MASK, c("ja_JP.UTF-8").as_ptr(), ptr::null_mut());
        if ja.is_null() {
            fail("newlocale(ja)", "non-null", "null");
        } else {
            check("nl_langinfo_l(ja MON_1)", "1月", &s(nl_langinfo_l(MON_1, ja)));
            check("nl_langinfo_l(ja CODESET)", "UTF-8", &s(nl_langinfo_l(CODESET, ja)));
        }
        let mix = newlocale(LC_TIME_MASK, c("es_ES.UTF-8").as_ptr(), ptr::null_mut());
        if mix.is_null() {
            fail("newlocale(es time)", "non-null", "null");
        } else {
            let old = uselocale(mix);
            strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), c("%B").as_ptr(), &tm);
            check("uselocale mixed %B", "marzo", &s(buf.as_ptr() as *const c_char));
            check("uselocale keeps numeric", ",", &langinfo(RADIXCHAR));
            uselocale(old);
            set(LC_ALL, "de_DE.UTF-8");
            freelocale(mix);
        }
        if !ja.is_null() {
            freelocale(ja);
        }

        // 收尾：恢复镜像默认 LANG。
        setenv(c("LANG").as_ptr(), c("C.UTF-8").as_ptr(), 1);
        set(LC_ALL, "C.UTF-8");

        if FAILURES != 0 {
            let msg = format!("localetest: FAILED ({})\n", FAILURES);
            let _ = write(2, msg.as_ptr() as *const c_void, msg.len());
            std::process::exit(1);
        }
        let msg = "localetest: all ok\n";
        let _ = write(1, msg.as_ptr() as *const c_void, msg.len());
    }
}
