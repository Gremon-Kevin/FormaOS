use crate::os;

pub(crate) fn debug_enabled() -> bool {
    let mut value = [0u8; 8];
    if matches!(
        os::getenv(b"DYNLINKER_DEBUG\0", &mut value),
        length if length == 4 && &value[..4] == b"true"
    ) {
        return true;
    }
    // 免环境变量的开关：镜像里存在 /State/dynlinker.debug 时也开遥测。
    // 服务/应用程序由 sysmgr 启动，命令行里塞环境变量很别扭；把标记文件做进
    // 镜像（或运行时 touch 一个）就能拿到装载计时。
    os::open(b"/State/dynlinker.debug\0", os::O_RDONLY) >= 0
}

/// 单调微秒（CLOCK_MONOTONIC）。装载计时用，只在遥测打开时才有意义。
pub(crate) fn now_ms() -> u64 {
    let mut ts = os::Timespec::default();
    let _ = os::clock_gettime(1, &mut ts);
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

/// `label` 后跟毫秒数，例如 `[dynlinker] load ms=12`。
pub(crate) fn report_ms(label: &[u8], value: u64) {
    report_u64(label, value);
}


pub(crate) fn fatal(message: &[u8]) -> ! {
    let _ = os::write(2, message);
    os::exit(127)
}

/// 测试契约标记（closure.js / relro.js 的 VGA 断言依赖）。**不受
/// DYNLINKER_DEBUG 门控**——这是契约输出，非调试遥测。
pub(crate) fn report_marker(message: &[u8]) {
    let _ = os::write(2, message);
}

/// 调试遥测：仅在 DYNLINKER_DEBUG=true 时输出。正常装载/解析路径零输出；
/// 失败由返回值传递，致命错误走 fatal（无条件）。
pub(crate) fn report(message: &[u8]) {
    if !debug_enabled() {
        return;
    }
    let _ = os::write(2, message);
}

pub(crate) fn report_u64(label: &[u8], value: u64) {
    if !debug_enabled() {
        return;
    }
    let _ = os::write(2, label);
    let mut digits = [0u8; 16];
    let mut number = value;
    for digit in digits.iter_mut().rev() {
        let value = (number & 0xf) as u8;
        *digit = if value < 10 {
            b'0' + value
        } else {
            b'a' + value - 10
        };
        number >>= 4;
    }
    let _ = os::write(2, &digits);
    let _ = os::write(2, b"\n");
}

/// Report `[T ms]` monotonic-millis timestamp followed by a label.
pub(crate) fn report_ts(label: &[u8]) {
    if !debug_enabled() {
        return;
    }
    let mut ts = os::Timespec::default();
    let _ = os::clock_gettime(1, &mut ts); // CLOCK_MONOTONIC
    let ms = ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000;
    let _ = os::write(2, b"[T ");
    let mut digits = [0u8; 16];
    let mut n = 0usize;
    let mut v = ms;
    if v == 0 {
        digits[n] = b'0';
        n += 1;
    }
    while v > 0 {
        digits[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
    }
    for i in (0..n).rev() {
        let _ = os::write(2, &digits[i..i + 1]);
    }
    let _ = os::write(2, b"] ");
    let _ = os::write(2, label);
    let _ = os::write(2, b"\n");
}
pub(crate) fn report_hex(label: &[u8], value: u64) {
    if !debug_enabled() {
        return;
    }
    let _ = os::write(2, label);
    let mut digits = [0u8; 16];
    let mut number = value;
    for digit in digits.iter_mut().rev() {
        let value = (number & 0xf) as u8;
        *digit = if value < 10 {
            b'0' + value
        } else {
            b'a' + value - 10
        };
        number >>= 4;
    }
    let _ = os::write(2, &digits);
    let _ = os::write(2, b"\n");
}
