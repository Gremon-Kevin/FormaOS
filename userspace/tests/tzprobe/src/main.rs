// tzprobe — 验证 libsystem 的 gmtime_r / localtime_r / hostname。
// 固定 epoch 1700000000 = 2023-11-14T22:13:20Z:
//   UTC 小时 22;UTC+8 小时 6(次日)。
// 输出:
//   TZPROBE: HOST=<hostname>
//   TZPROBE: T=1700000000 UTC=22 LOCAL=<hour> OFF=<tm_gmtoff> ZONE=<tm_zone>
use std::io::Write;

fn main() {
    let mut out = std::io::stdout();
    let mut host = [0i8; 64];
    let hr = unsafe { libc::gethostname(host.as_mut_ptr(), host.len() - 1) };
    let host_s = if hr == 0 {
        let n = host.iter().position(|&c| c == 0).unwrap_or(host.len());
        String::from_utf8_lossy(unsafe {
            std::slice::from_raw_parts(host.as_ptr() as *const u8, n)
        })
        .into_owned()
    } else {
        String::from("?")
    };

    let t: libc::time_t = 1700000000;
    let mut gm: libc::posix_std_ext::tm = unsafe { std::mem::zeroed() };
    let mut lt: libc::posix_std_ext::tm = unsafe { std::mem::zeroed() };
    let g = unsafe { libc::posix_std_ext::gmtime_r(&t, &mut gm) };
    let l = unsafe { libc::posix_std_ext::localtime_r(&t, &mut lt) };
    let zone = if l.is_null() || lt.tm_zone.is_null() {
        String::from("?")
    } else {
        unsafe { std::ffi::CStr::from_ptr(lt.tm_zone) }
            .to_string_lossy()
            .into_owned()
    };
    let g_hour = if g.is_null() { -1 } else { gm.tm_hour };
    let l_hour = if l.is_null() { -1 } else { lt.tm_hour };
    let off = if l.is_null() { 0 } else { lt.tm_gmtoff };

    let _ = writeln!(out, "TZPROBE: HOST={}", host_s);
    let _ = writeln!(
        out,
        "TZPROBE: T={} UTC={} LOCAL={} OFF={} ZONE={}",
        t, g_hour, l_hour, off, zone
    );
    let _ = out.flush();
}
