// 时区：POSIX TZ 规则 + TZif(zoneinfo) 解析。
//
// 优先级：
//   1. `TZ` 环境变量（含 `:` 前缀的路径/名字）；
//   2. /Config/system/timezone；
//   3. builtin 名字表（固定偏移）→ UTC。
//
// TZ 值支持两种形式：
//   - POSIX: `EST5EDT,M3.2.0,M11.1.0`（无数据文件即可表达 DST）；
//   - IANA 名字/路径: `Asia/Shanghai` → 读 `/System/share/zoneinfo/<name>`
//     （或 /usr/share/zoneinfo）的 TZif（v1/v2/v3），文件不存在时退回
//     内置固定偏移表。
//
// TZif 解析只取 transitions/types/abbreviations；闰秒表跳过。

use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};

use crate::system::{civil_from_days, days_from_civil, floor_div};

#[derive(Clone, Copy)]
struct TzType {
    off: i32,
    isdst: bool,
    abbr: [u8; 16],
    abbr_len: u8,
}

#[derive(Clone, Copy)]
enum RuleDay {
    JulianNoLeap(u16), // Jn: 1..365, no Feb 29
    Julian(u16),       // n: 0..365, includes Feb 29
    MonthWeekDay(u8, u8, u8),
}

#[derive(Clone, Copy)]
struct PosixRule {
    std_off: i32,
    dst_off: i32,
    std_abbr: [u8; 16],
    std_len: u8,
    dst_abbr: [u8; 16],
    dst_len: u8,
    start: RuleDay,
    end: RuleDay,
    start_time: i32,
    end_time: i32,
}

struct TzData {
    transitions: Vec<i64>,
    idx: Vec<u8>,
    types: Vec<TzType>,
    default_type: usize,
    rule: Option<PosixRule>,
    fixed_off: i32,
    fixed_abbr: [u8; 16],
    fixed_len: u8,
    name: [u8; 64],
    name_len: usize,
}

pub struct TzInfo {
    pub off: i32,
    pub isdst: bool,
    pub zone: *const i8,
}

static TZ_PTR: AtomicPtr<TzData> = AtomicPtr::new(core::ptr::null_mut());

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> Option<i64> {
    let s = b.get(at..at + 8)?;
    Some(i64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn read_file(path: &[u8]) -> Option<Vec<u8>> {
    let mut p = [0u8; 128];
    let n = path.len().min(127);
    p[..n].copy_from_slice(&path[..n]);
    let fd = unsafe {
        crate::impl_x86_64::open(
            p.as_ptr() as *const core::ffi::c_char,
            0,
        )
    };
    if fd < 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let r = crate::impl_x86_64::read(
            fd,
            buf.as_mut_ptr() as *mut c_void,
            buf.len(),
        );
        if r <= 0 {
            break;
        }
        out.extend_from_slice(&buf[..r as usize]);
        if out.len() > 1 << 20 {
            break;
        }
    }
    crate::impl_x86_64::close(fd);
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn abbr_from(bytes: &[u8], mut len: usize) -> ([u8; 16], u8) {
    let mut a = [0u8; 16];
    len = len.min(15);
    a[..len].copy_from_slice(&bytes[..len]);
    (a, len as u8)
}

/// 解析一个 TZif 文件。返回 (transitions, idx, types, default_type, rule)。
fn parse_tzif(
    data: &[u8],
) -> Option<(Vec<i64>, Vec<u8>, Vec<TzType>, usize, Option<PosixRule>)> {
    if data.len() < 44 || &data[..4] != b"TZif" {
        return None;
    }
    let mut version = data[4];
    let mut pos = 0usize;

    let parse_block = |data: &[u8], pos: usize, wide: bool| -> Option<(
        Vec<i64>,
        Vec<u8>,
        Vec<TzType>,
        usize,
        Option<PosixRule>,
        usize,
        usize,
    )> {
        let isutcnt = be32(data, pos + 20)? as usize;
        let isstdcnt = be32(data, pos + 24)? as usize;
        let leapcnt = be32(data, pos + 28)? as usize;
        let timecnt = be32(data, pos + 32)? as usize;
        let typecnt = be32(data, pos + 36)? as usize;
        let charcnt = be32(data, pos + 40)? as usize;
        let mut p = pos + 44;
        let tsize = if wide { 8 } else { 4 };
        let mut transitions = Vec::with_capacity(timecnt);
        for _ in 0..timecnt {
            if wide {
                transitions.push(be64(data, p)?);
                p += 8;
            } else {
                transitions.push(be32(data, p)? as i32 as i64);
                p += 4;
            }
        }
        let idx = data.get(p..p + timecnt)?.to_vec();
        p += timecnt;
        let type_base = p;
        let mut types = Vec::with_capacity(typecnt);
        p += typecnt * 6;
        let abbr_base = p;
        p += charcnt;
        p += leapcnt * (tsize + 4);
        p += isstdcnt + isutcnt;
        for i in 0..typecnt {
            let off = be32(data, type_base + i * 6)? as i32;
            let isdst = *data.get(type_base + i * 6 + 4)? != 0;
            let ai = *data.get(type_base + i * 6 + 5)? as usize;
            let rest = data.get(abbr_base + ai..abbr_base + charcnt)?;
            let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            let (abbr, abbr_len) = abbr_from(&rest[..len], len);
            types.push(TzType {
                off,
                isdst,
                abbr,
                abbr_len,
            });
        }
        Some((transitions, idx, types, 0, None, p, timecnt))
    };

    let mut parsed = parse_block(data, 0, false)?;
    // v2/v3：跳过 v1 块，读 64 位块 + 尾部 POSIX 规则。
    if version >= b'2' {
        let mut p = parsed.5;
        if p + 4 <= data.len() && &data[p..p + 4] == b"TZif" {
            let wide = parse_block(data, p, true)?;
            let mut q = wide.5;
            // footer: \n <TZ string> \n
            if q < data.len() {
                if data[q] == b'\n' {
                    q += 1;
                }
                let end = data[q..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map(|x| q + x)
                    .unwrap_or(data.len());
                let rule = parse_posix(&data[q..end]);
                parsed = (wide.0, wide.1, wide.2, wide.3, rule, end, wide.6);
            } else {
                parsed = (wide.0, wide.1, wide.2, wide.3, None, q, wide.6);
            }
        }
        version = b'2';
    }
    let _ = version;
    Some((
        parsed.0,
        parsed.1,
        parsed.2,
        parsed.3,
        parsed.4,
    ))
}

fn parse_name(b: &[u8], p: &mut usize) -> Option<([u8; 16], u8)> {
    if *p >= b.len() {
        return None;
    }
    if b[*p] == b'<' {
        let start = *p + 1;
        let mut q = start;
        while q < b.len() && b[q] != b'>' {
            q += 1;
        }
        if q >= b.len() {
            return None;
        }
        *p = q + 1;
        return Some(abbr_from(&b[start..q], q - start));
    }
    let start = *p;
    let mut q = start;
    while q < b.len() && b[q].is_ascii_alphabetic() {
        q += 1;
    }
    if q - start < 3 {
        return None;
    }
    *p = q;
    Some(abbr_from(&b[start..q], q - start))
}

/// POSIX offset：值表示「本地时间加多少等于 UTC」，所以 UTC 偏移是负值。
fn parse_hms(b: &[u8], p: &mut usize) -> Option<i32> {
    let mut sign = 1i32;
    if *p < b.len() && (b[*p] == b'+' || b[*p] == b'-') {
        if b[*p] == b'-' {
            sign = -1;
        }
        *p += 1;
    }
    let mut v = 0i32;
    let mut digits = 0;
    while *p < b.len() && b[*p].is_ascii_digit() && digits < 3 {
        v = v * 10 + (b[*p] - b'0') as i32;
        *p += 1;
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    let mut secs = v * 3600;
    if *p < b.len() && b[*p] == b':' {
        *p += 1;
        let mut m = 0i32;
        let mut d = 0;
        while *p < b.len() && b[*p].is_ascii_digit() && d < 2 {
            m = m * 10 + (b[*p] - b'0') as i32;
            *p += 1;
            d += 1;
        }
        secs += m * 60;
        if *p < b.len() && b[*p] == b':' {
            *p += 1;
            let mut s = 0i32;
            let mut d2 = 0;
            while *p < b.len() && b[*p].is_ascii_digit() && d2 < 2 {
                s = s * 10 + (b[*p] - b'0') as i32;
                *p += 1;
                d2 += 1;
            }
            secs += s;
        }
    }
    Some(sign * secs)
}

fn parse_rule_day(b: &[u8], p: &mut usize) -> Option<RuleDay> {
    if *p >= b.len() {
        return None;
    }
    if b[*p] == b'M' {
        *p += 1;
        let mut m = 0u8;
        while *p < b.len() && b[*p].is_ascii_digit() {
            m = m * 10 + (b[*p] - b'0');
            *p += 1;
        }
        if *p >= b.len() || b[*p] != b'.' {
            return None;
        }
        *p += 1;
        let w = b.get(*p)? - b'0';
        *p += 1;
        if *p >= b.len() || b[*p] != b'.' {
            return None;
        }
        *p += 1;
        let d = b.get(*p)? - b'0';
        *p += 1;
        Some(RuleDay::MonthWeekDay(m, w, d))
    } else if b[*p] == b'J' {
        *p += 1;
        let mut n = 0u16;
        while *p < b.len() && b[*p].is_ascii_digit() {
            n = n * 10 + (b[*p] - b'0') as u16;
            *p += 1;
        }
        Some(RuleDay::JulianNoLeap(n))
    } else {
        let mut n = 0u16;
        while *p < b.len() && b[*p].is_ascii_digit() {
            n = n * 10 + (b[*p] - b'0') as u16;
            *p += 1;
        }
        Some(RuleDay::Julian(n))
    }
}

fn parse_posix(spec: &[u8]) -> Option<PosixRule> {
    let mut p = 0usize;
    if spec.is_empty() {
        return None;
    }
    let (std_abbr, std_len) = parse_name(spec, &mut p)?;
    let std_v = parse_hms(spec, &mut p)?;
    let std_off = -std_v;
    if p >= spec.len() {
        return Some(PosixRule {
            std_off,
            dst_off: std_off,
            std_abbr,
            std_len,
            dst_abbr: std_abbr,
            dst_len: std_len,
            start: RuleDay::Julian(0),
            end: RuleDay::Julian(0),
            start_time: 2 * 3600,
            end_time: 2 * 3600,
        });
    }
    // DST 名字与偏移（紧跟标准偏移，没有逗号）
    let (dst_abbr, dst_len) = parse_name(spec, &mut p)?;
    let dst_off = if p < spec.len() && (spec[p] == b'+' || spec[p] == b'-' || spec[p].is_ascii_digit())
    {
        -(parse_hms(spec, &mut p)?)
    } else {
        std_off + 3600
    };
    if p >= spec.len() {
        // 没有显式规则：按 POSIX 的默认（美国规则）。
        return Some(PosixRule {
            std_off,
            dst_off,
            std_abbr,
            std_len,
            dst_abbr,
            dst_len,
            start: RuleDay::MonthWeekDay(3, 2, 0),
            end: RuleDay::MonthWeekDay(11, 1, 0),
            start_time: 2 * 3600,
            end_time: 2 * 3600,
        });
    }
    if spec[p] != b',' {
        return None;
    }
    p += 1;
    let start = parse_rule_day(spec, &mut p)?;
    let mut start_time = 2 * 3600;
    if p < spec.len() && spec[p] == b'/' {
        p += 1;
        start_time = parse_hms(spec, &mut p)?;
    }
    if p >= spec.len() || spec[p] != b',' {
        return None;
    }
    p += 1;
    let end = parse_rule_day(spec, &mut p)?;
    let mut end_time = 2 * 3600;
    if p < spec.len() && spec[p] == b'/' {
        p += 1;
        end_time = parse_hms(spec, &mut p)?;
    }
    Some(PosixRule {
        std_off,
        dst_off,
        std_abbr,
        std_len,
        dst_abbr,
        dst_len,
        start,
        end,
        start_time,
        end_time,
    })
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn rule_day_of_year(rule: RuleDay, year: i64) -> i64 {
    match rule {
        RuleDay::JulianNoLeap(n) => {
            let n = n.max(1) as i64;
            if is_leap(year) && n >= 60 {
                n
            } else {
                n - 1
            }
        }
        RuleDay::Julian(n) => {
            let n = n as i64;
            if !is_leap(year) && n >= 59 {
                n
            } else {
                n
            }
        }
        RuleDay::MonthWeekDay(m, w, d) => {
            let m = m.clamp(1, 12) as i64;
            let w = w.clamp(1, 5) as i64;
            let d = (d % 7) as i64;
            let first = days_from_civil(year, m, 1);
            let first_wday = (first + 4).rem_euclid(7); // 1970-01-01 = Thursday
            let mut day = 1 + (d - first_wday).rem_euclid(7);
            day += (w - 1) * 7;
            let dim = days_in_month(year, m);
            if day > dim {
                day -= 7;
            }
            let date = days_from_civil(year, m, day);
            date - days_from_civil(year, 1, 1)
        }
    }
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn transition_utc(year: i64, rule: RuleDay, secs_of_day: i32, off: i32) -> i64 {
    let doy = rule_day_of_year(rule, year);
    days_from_civil(year, 1, 1) * 86400 + doy * 86400 + secs_of_day as i64 - off as i64
}

impl TzData {
    fn local_year(&self, secs: i64, off: i32) -> i64 {
        civil_from_days(floor_div(secs + off as i64, 86400)).0
    }

    fn posix_info(&self, r: &PosixRule, secs: i64) -> TzInfo {
        let year = self.local_year(secs, r.std_off);
        let start = transition_utc(year, r.start, r.start_time, r.std_off);
        let end = transition_utc(year, r.end, r.end_time, r.dst_off);
        let dst = if start < end {
            secs >= start && secs < end
        } else {
            secs >= start || secs < end
        };
        if dst {
            TzInfo {
                off: r.dst_off,
                isdst: true,
                zone: r.dst_abbr.as_ptr() as *const i8,
            }
        } else {
            TzInfo {
                off: r.std_off,
                isdst: false,
                zone: r.std_abbr.as_ptr() as *const i8,
            }
        }
    }

    pub fn info_at(&self, secs: i64) -> TzInfo {
        if !self.transitions.is_empty() {
            let pos = self.transitions.partition_point(|&t| t <= secs);
            let ti = if pos == 0 {
                self.default_type
            } else {
                self.idx[pos - 1] as usize
            };
            if let Some(t) = self.types.get(ti) {
                return TzInfo {
                    off: t.off,
                    isdst: t.isdst,
                    zone: t.abbr.as_ptr() as *const i8,
                };
            }
        }
        if let Some(r) = self.rule.as_ref() {
            return self.posix_info(r, secs);
        }
        TzInfo {
            off: self.fixed_off,
            isdst: false,
            zone: self.fixed_abbr.as_ptr() as *const i8,
        }
    }

    pub fn std_off(&self) -> i32 {
        if let Some(r) = self.rule {
            r.std_off
        } else {
            self.fixed_off
        }
    }
}

fn builtin_fixed(name: &[u8]) -> Option<i32> {
    // 与 system.rs 的内置表保持一致（固定偏移，无 DST）。
    let table: &[(&[u8], i32)] = &[
        (b"UTC", 0),
        (b"GMT", 0),
        (b"Asia/Shanghai", 8 * 3600),
        (b"Asia/Hong_Kong", 8 * 3600),
        (b"Asia/Taipei", 8 * 3600),
        (b"Asia/Singapore", 8 * 3600),
        (b"Asia/Tokyo", 9 * 3600),
        (b"Asia/Seoul", 9 * 3600),
        (b"Europe/London", 0),
        (b"Europe/Paris", 3600),
        (b"Europe/Berlin", 3600),
        (b"Europe/Moscow", 3 * 3600),
        (b"America/New_York", -5 * 3600),
        (b"America/Chicago", -6 * 3600),
        (b"America/Denver", -7 * 3600),
        (b"America/Los_Angeles", -8 * 3600),
        (b"Australia/Sydney", 10 * 3600),
        (b"Pacific/Auckland", 12 * 3600),
    ];
    for (n, off) in table {
        if *n == name {
            return Some(*off);
        }
    }
    None
}

/// 载入/切换时区。`spec` 是 TZ 的原始值（可能为 `:Asia/Shanghai`）。
pub fn load(spec: &[u8]) {
    let mut name = [0u8; 64];
    let n = spec.len().min(63);
    name[..n].copy_from_slice(&spec[..n]);

    let mut body = spec;
    if body.first() == Some(&b':') {
        body = &body[1..];
    }

    let mut data: Option<TzData> = None;

    if body.contains(&b'/') || body == b"UTC" || body == b"GMT" || body.starts_with(b"Etc/") {
        // FormaOS 的系统数据在 /System/share（没有 /usr 树）；同时保留
        // /usr/share 兜底，便于外部 rootfs 直接复用 Linux 布局。
        let prefixes: [&[u8]; 2] = [
            b"/System/share/zoneinfo/",
            b"/usr/share/zoneinfo/",
        ];
        let mut bytes = None;
        for prefix in prefixes {
            let mut path = [0u8; 160];
            if prefix.len() + body.len() >= path.len() {
                continue;
            }
            path[..prefix.len()].copy_from_slice(prefix);
            path[prefix.len()..prefix.len() + body.len()].copy_from_slice(body);
            if let Some(b) = read_file(&path[..prefix.len() + body.len()]) {
                bytes = Some(b);
                break;
            }
        }
        if let Some(bytes) = bytes {
            if let Some((transitions, idx, types, _d, rule)) = parse_tzif(&bytes) {
                if let Some((transitions, idx, types, _d, rule)) = parse_tzif(&bytes) {
                    let mut default_type = 0usize;
                    for (i, t) in types.iter().enumerate() {
                        if !t.isdst {
                            default_type = i;
                            break;
                        }
                    }
                    data = Some(TzData {
                        transitions,
                        idx,
                        types,
                        default_type,
                        rule,
                        fixed_off: 0,
                        fixed_abbr: [0; 16],
                        fixed_len: 0,
                        name,
                        name_len: n,
                    });
                }
            }
        }
    }

    if data.is_none() {
        if let Some(rule) = parse_posix(body) {
            data = Some(TzData {
                transitions: Vec::new(),
                idx: Vec::new(),
                types: Vec::new(),
                default_type: 0,
                rule: Some(rule),
                fixed_off: 0,
                fixed_abbr: [0; 16],
                fixed_len: 0,
                name,
                name_len: n,
            });
        }
    }

    if data.is_none() {
        let off = builtin_fixed(body).unwrap_or(0);
        let (abbr, abbr_len) = abbr_from(body, body.len().min(15));
        data = Some(TzData {
            transitions: Vec::new(),
            idx: Vec::new(),
            types: Vec::new(),
            default_type: 0,
            rule: None,
            fixed_off: off,
            fixed_abbr: abbr,
            fixed_len: abbr_len,
            name,
            name_len: n,
        });
    }

    let boxed = alloc::boxed::Box::new(data.unwrap());
    let raw = alloc::boxed::Box::into_raw(boxed);
    let old = TZ_PTR.swap(raw, Ordering::AcqRel);
    if !old.is_null() {
        // 旧数据可能仍被并发读取：不释放，交给进程生命周期。
    }
}

pub fn info_at(secs: i64) -> TzInfo {
    let p = TZ_PTR.load(Ordering::Acquire);
    if p.is_null() {
        // 未调用 tzset：按 UTC。
        return TzInfo {
            off: 0,
            isdst: false,
            zone: b"UTC\0".as_ptr() as *const i8,
        };
    }
    unsafe { (*p).info_at(secs) }
}

pub fn std_off() -> i32 {
    let p = TZ_PTR.load(Ordering::Acquire);
    if p.is_null() {
        0
    } else {
        unsafe { (*p).std_off() }
    }
}
