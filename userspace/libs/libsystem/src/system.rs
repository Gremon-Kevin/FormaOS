// system.rs — 主机名与时区(唯一实现)。
//
// 配置面:
//   /Config/system/hostname   主机名(单行,≤63 字节,字符 [A-Za-z0-9.-])
//   /Config/system/timezone   时区(单行;可用 TZ 环境变量临时覆盖)
//
// 时区取值:
//   UTC / GMT / Z                        → +00:00
//   UTC+8 / UTC-5 / GMT+05:30            → 显式偏移(东为正)
//   +08:00 / -0530 / 8                   → 显式偏移
//   Asia/Shanghai 等常用 IANA 名称        → 内置固定偏移表
//
// 说明:内置表是**固定偏移**(不建模夏令时)。需要 DST 的部署应通过
// 显式偏移配置,或在未来接入 zoneinfo。相同输入永远得到相同结果。
//
// 对外接口:
//   gethostname/uname(impl_x86_64) 、sethostname(posix)
//   localtime/localtime_r/gmtime/gmtime_r/mktime/timegm/tzset
#![allow(static_mut_refs)]

use core::ffi::c_char;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

const HOST_PATH: &[u8] = b"/Config/system/hostname\0";
const TZ_PATH: &[u8] = b"/Config/system/timezone\0";
const HOST_FALLBACK: &[u8] = b"formaos";
const TZ_FALLBACK: &[u8] = b"UTC";

const O_RDONLY: i32 = 0;
const O_WRONLY: i32 = 1;
const O_CREAT: i32 = 0o100;
const O_TRUNC: i32 = 0o1000;

use crate::impl_x86_64::{close, geteuid, open, read, write};

// ---------------------------------------------------------------------------
// 文件小工具
// ---------------------------------------------------------------------------

fn read_cfg(path: &[u8], out: &mut [u8]) -> usize {
    unsafe {
        let fd = open(path.as_ptr() as *const c_char, O_RDONLY);
        if fd < 0 {
            return 0;
        }
        let mut n = 0usize;
        while n < out.len() {
            let r = read(fd, out[n..].as_mut_ptr() as *mut core::ffi::c_void, out.len() - n);
            if r <= 0 {
                break;
            }
            n += r as usize;
        }
        close(fd);
        trim(&mut out[..n])
    }
}

fn write_cfg(path: &[u8], data: &[u8]) -> bool {
    unsafe {
        let fd = open(path.as_ptr() as *const c_char, O_WRONLY | O_CREAT | O_TRUNC, 0o644);
        if fd < 0 {
            return false;
        }
        let mut off = 0usize;
        let mut ok = true;
        while off < data.len() {
            let w = write(fd, data[off..].as_ptr() as *const core::ffi::c_void, data.len() - off);
            if w <= 0 {
                ok = false;
                break;
            }
            off += w as usize;
        }
        close(fd);
        ok
    }
}

fn trim(buf: &mut [u8]) -> usize {
    let mut a = 0usize;
    let mut b = buf.len();
    while a < b && (buf[a] == b' ' || buf[a] == b'\t' || buf[a] == b'\r' || buf[a] == b'\n') {
        a += 1;
    }
    while b > a && (buf[b - 1] == b' ' || buf[b - 1] == b'\t' || buf[b - 1] == b'\r' || buf[b - 1] == b'\n') {
        b -= 1;
    }
    if a > 0 {
        buf.copy_within(a..b, 0);
    }
    b - a
}

// ---------------------------------------------------------------------------
// 主机名
// ---------------------------------------------------------------------------

static mut HOST: [u8; 64] = [0; 64];
static mut HOST_LEN: usize = 0;
static HOST_LOADED: AtomicBool = AtomicBool::new(false);

/// 复制当前主机名到 out,返回字节数(不含 NUL)。
pub fn hostname_into(out: &mut [u8]) -> usize {
    unsafe {
        if !HOST_LOADED.load(Ordering::Acquire) {
            let n = read_cfg(HOST_PATH, &mut HOST);
            if n == 0 || !valid_hostname(&HOST[..n]) {
                HOST[..HOST_FALLBACK.len()].copy_from_slice(HOST_FALLBACK);
                HOST_LEN = HOST_FALLBACK.len();
            } else {
                HOST_LEN = n;
            }
            HOST_LOADED.store(true, Ordering::Release);
        }
        let n = HOST_LEN.min(out.len());
        out[..n].copy_from_slice(&HOST[..n]);
        n
    }
}

fn valid_hostname(s: &[u8]) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.iter().all(|&c| {
            c.is_ascii_alphanumeric() || c == b'-' || c == b'.' || c == b'_'
        })
}

/// 设置主机名(root)。写配置后立即对当前进程生效。
pub fn set_hostname(s: &[u8]) -> i32 {
    if unsafe { geteuid() } != 0 {
        return -1; // EPERM
    }
    if !valid_hostname(s) {
        return -22; // EINVAL
    }
    let mut line = [0u8; 65];
    let n = s.len().min(63);
    line[..n].copy_from_slice(&s[..n]);
    line[n] = b'\n';
    if !write_cfg(HOST_PATH, &line[..n + 1]) {
        return -5; // EIO
    }
    unsafe {
        HOST[..n].copy_from_slice(&s[..n]);
        HOST_LEN = n;
        HOST_LOADED.store(true, Ordering::Release);
    }
    0
}

// ---------------------------------------------------------------------------
// 时区
// ---------------------------------------------------------------------------

/// 相对 UTC 的偏移(秒,东为正)。固定偏移,不含 DST。
static TZ_OFFSET: AtomicI32 = AtomicI32::new(0);
static TZ_LOADED: AtomicBool = AtomicBool::new(false);
static mut TZ_NAME: [u8; 64] = [0; 64];
static mut TZ_NAME_LEN: usize = 0;

/// 时区规范名(用于 tm_zone);保证以 NUL 结尾。
static mut TZ_ZONE: [u8; 65] = [0; 65];

fn tz_reload() {
    let mut spec = [0u8; 64];
    // TZ 环境变量优先(程序可临时覆盖);否则读系统配置。
    let mut n = 0usize;
    if let Some(env) = env_value(b"TZ\0") {
        let len = env.len().min(spec.len());
        spec[..len].copy_from_slice(&env[..len]);
        n = len;
    }
    if n == 0 {
        n = read_cfg(TZ_PATH, &mut spec);
    }
    if n == 0 {
        let fb = TZ_FALLBACK;
        spec[..fb.len()].copy_from_slice(fb);
        n = fb.len();
    }
    let off = parse_offset(&spec[..n]);
    TZ_OFFSET.store(off, Ordering::Release);
    unsafe {
        let name_len = n.min(63);
        TZ_NAME[..name_len].copy_from_slice(&spec[..name_len]);
        TZ_NAME_LEN = name_len;
        // tm_zone:配置名(截断到 64 字节)。
        TZ_ZONE[..name_len].copy_from_slice(&spec[..name_len]);
        TZ_ZONE[name_len] = 0;
    }
    TZ_LOADED.store(true, Ordering::Release);
}

pub fn tz_offset() -> i32 {
    if !TZ_LOADED.load(Ordering::Acquire) {
        tz_reload();
    }
    TZ_OFFSET.load(Ordering::Acquire)
}

pub fn tz_name() -> &'static [u8] {
    if !TZ_LOADED.load(Ordering::Acquire) {
        tz_reload();
    }
    unsafe { &TZ_NAME[..TZ_NAME_LEN] }
}

fn zone_ptr() -> *const c_char {
    if !TZ_LOADED.load(Ordering::Acquire) {
        tz_reload();
    }
    unsafe { TZ_ZONE.as_ptr() as *const c_char }
}

/// 读环境变量(不分配;栈上 128 字节足够 TZ/主机名类短值)。
fn env_value(name: &[u8]) -> Option<[u8; 128]> {
    // 直接走内核 env syscall,避免 getenv 的堆分配。
    let mut buf = [0u8; 128];
    let ret = unsafe {
        crate::impl_x86_64::syscall3(
            crate::api::SYS_getenv as u64,
            name.as_ptr() as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
        )
    };
    if ret <= 0 {
        None
    } else {
        Some(buf)
    }
}

fn parse_offset(spec: &[u8]) -> i32 {
    let s = spec;
    if s.is_empty() {
        return 0;
    }
    // 大小写不敏感的常见零时区名。
    let eq = |a: &[u8], b: &[u8]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y));
    if eq(s, b"UTC") || eq(s, b"GMT") || eq(s, b"Z") || eq(s, b"ETC/UTC") || eq(s, b"ETC/GMT") || eq(s, b"UNIVERSAL") {
        return 0;
    }
    // 显式偏移:UTC+8 / GMT-05:30 / +08:00 / -0530 / 8
    let body = if s.len() >= 3 && (eq(&s[..3], b"UTC") || eq(&s[..3], b"GMT")) {
        &s[3..]
    } else {
        s
    };
    if let Some(off) = parse_numeric_offset(body) {
        return off;
    }
    // 内置 IANA 名称表(固定偏移)。
    for (name, off) in ZONES {
        if eq(s, name.as_bytes()) {
            return *off;
        }
    }
    0
}

/// `+HH`, `-HH`, `+HH:MM`, `-HHMM`, `HH`;返回秒(东为正)。
fn parse_numeric_offset(b: &[u8]) -> Option<i32> {
    if b.is_empty() {
        return None;
    }
    let (sign, rest) = match b[0] {
        b'+' => (1i32, &b[1..]),
        b'-' => (-1i32, &b[1..]),
        _ => (1i32, b),
    };
    if rest.is_empty() {
        return None;
    }
    let (h, m) = if rest.len() == 3 && rest[2] == b':' {
        (&rest[..2], &rest[3..])
    } else if rest.len() == 2 && rest[1] == b':' {
        (&rest[..1], &rest[2..])
    } else if rest.len() == 5 {
        (&rest[..2], &rest[2..])
    } else if rest.len() == 4 {
        (&rest[..2], &rest[2..])
    } else {
        (rest, &[][..])
    };
    let hh = dec(h)?;
    let mm = if m.is_empty() { 0 } else { dec(m)? };
    if hh > 14 || mm > 59 {
        return None;
    }
    Some(sign * (hh as i32 * 3600 + mm as i32 * 60))
}

fn dec(b: &[u8]) -> Option<u32> {
    if b.is_empty() || b.len() > 2 {
        return None;
    }
    let mut v = 0u32;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

static ZONES: &[(&str, i32)] = &[
    ("Asia/Shanghai", 8 * 3600),
    ("Asia/Chongqing", 8 * 3600),
    ("Asia/Hong_Kong", 8 * 3600),
    ("Asia/Macau", 8 * 3600),
    ("Asia/Taipei", 8 * 3600),
    ("Asia/Singapore", 8 * 3600),
    ("Asia/Manila", 8 * 3600),
    ("Asia/Tokyo", 9 * 3600),
    ("Asia/Seoul", 9 * 3600),
    ("Asia/Bangkok", 7 * 3600),
    ("Asia/Jakarta", 7 * 3600),
    ("Asia/Ho_Chi_Minh", 7 * 3600),
    ("Asia/Kolkata", 5 * 3600 + 1800),
    ("Asia/Karachi", 5 * 3600),
    ("Asia/Dubai", 4 * 3600),
    ("Europe/London", 0),
    ("Europe/Dublin", 0),
    ("Europe/Lisbon", 0),
    ("Europe/Paris", 3600),
    ("Europe/Berlin", 3600),
    ("Europe/Rome", 3600),
    ("Europe/Madrid", 3600),
    ("Europe/Amsterdam", 3600),
    ("Europe/Moscow", 3 * 3600),
    ("Europe/Istanbul", 3 * 3600),
    ("Africa/Cairo", 2 * 3600),
    ("Africa/Johannesburg", 2 * 3600),
    ("Africa/Lagos", 3600),
    ("America/New_York", -5 * 3600),
    ("America/Toronto", -5 * 3600),
    ("America/Chicago", -6 * 3600),
    ("America/Denver", -7 * 3600),
    ("America/Los_Angeles", -8 * 3600),
    ("America/Vancouver", -8 * 3600),
    ("America/Sao_Paulo", -3 * 3600),
    ("America/Argentina/Buenos_Aires", -3 * 3600),
    ("Australia/Sydney", 10 * 3600),
    ("Australia/Melbourne", 10 * 3600),
    ("Australia/Perth", 8 * 3600),
    ("Pacific/Auckland", 12 * 3600),
    ("Pacific/Honolulu", -10 * 3600),
];

// ---------------------------------------------------------------------------
// 时间换算(Howard Hinnant civil-from-days,无循环)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct Tm {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
    pub tm_gmtoff: i64,
    pub tm_zone: *const c_char,
}

fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

/// days since 1970-01-01 → (year, month 1..12, day 1..31)。
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = floor_div(z, 146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month 1..12, day 1..31) → days since 1970-01-01。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = floor_div(y, 400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn fill_tm(secs: i64, out: &mut Tm, off: i32, dst: i32) {
    let t = secs + off as i64;
    let days = floor_div(t, 86400);
    let rem = t - days * 86400;
    let (y, m, d) = civil_from_days(days);
    let jan1 = days_from_civil(y, 1, 1);
    out.tm_sec = (rem % 60) as i32;
    out.tm_min = ((rem / 60) % 60) as i32;
    out.tm_hour = (rem / 3600) as i32;
    out.tm_mday = d as i32;
    out.tm_mon = (m - 1) as i32;
    out.tm_year = (y - 1900) as i32;
    out.tm_wday = ((days + 4).rem_euclid(7)) as i32;
    out.tm_yday = (days - jan1) as i32;
    out.tm_isdst = dst;
    out.tm_gmtoff = off as i64;
    out.tm_zone = zone_ptr();
}

static mut TM_BUF: Tm = Tm {
    tm_sec: 0,
    tm_min: 0,
    tm_hour: 0,
    tm_mday: 0,
    tm_mon: 0,
    tm_year: 0,
    tm_wday: 0,
    tm_yday: 0,
    tm_isdst: 0,
    tm_gmtoff: 0,
    tm_zone: core::ptr::null(),
};

#[no_mangle]
pub extern "C" fn tzset() {
    tz_reload();
}

#[no_mangle]
pub extern "C" fn gmtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm {
    if timep.is_null() || result.is_null() {
        return core::ptr::null_mut();
    }
    let secs = unsafe { *timep };
    unsafe { fill_tm(secs, &mut *result, 0, 0) };
    result
}

#[no_mangle]
pub extern "C" fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm {
    if timep.is_null() || result.is_null() {
        return core::ptr::null_mut();
    }
    let secs = unsafe { *timep };
    let off = tz_offset();
    unsafe { fill_tm(secs, &mut *result, off, 0) };
    result
}

#[no_mangle]
pub extern "C" fn gmtime(timep: *const i64) -> *mut Tm {
    unsafe { gmtime_r(timep, &mut TM_BUF) }
}

#[no_mangle]
pub extern "C" fn localtime(timep: *const i64) -> *mut Tm {
    unsafe { localtime_r(timep, &mut TM_BUF) }
}

/// tm(本地时区)→ epoch 秒。
#[no_mangle]
pub extern "C" fn mktime(tm: *mut Tm) -> i64 {
    if tm.is_null() {
        return -1;
    }
    let off = tz_offset();
    unsafe {
        let days = days_from_civil(
            (*tm).tm_year as i64 + 1900,
            (*tm).tm_mon as i64 + 1,
            (*tm).tm_mday as i64,
        );
        let secs = days * 86400
            + (*tm).tm_hour as i64 * 3600
            + (*tm).tm_min as i64 * 60
            + (*tm).tm_sec as i64
            - off as i64;
        fill_tm(secs, &mut *tm, off, 0);
        secs
    }
}

/// tm(UTC)→ epoch 秒。
#[no_mangle]
pub extern "C" fn timegm(tm: *mut Tm) -> i64 {
    if tm.is_null() {
        return -1;
    }
    unsafe {
        let days = days_from_civil(
            (*tm).tm_year as i64 + 1900,
            (*tm).tm_mon as i64 + 1,
            (*tm).tm_mday as i64,
        );
        let secs = days * 86400
            + (*tm).tm_hour as i64 * 3600
            + (*tm).tm_min as i64 * 60
            + (*tm).tm_sec as i64;
        fill_tm(secs, &mut *tm, 0, 0);
        secs
    }
}
