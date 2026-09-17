use libos as os;

pub(crate) fn debug_enabled() -> bool {
    let mut value = [0u8; 8];
    matches!(
        os::getenv(b"DYNLINKER_DEBUG\0", &mut value),
        length if length == 4 && &value[..4] == b"true"
    )
}

pub(crate) fn fatal(message: &[u8]) -> ! {
    let _ = os::write(2, message);
    os::exit(127)
}

pub(crate) fn report(message: &[u8]) {
    let _ = os::write(2, message);
}

pub(crate) fn report_u64(label: &[u8], value: u64) {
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
pub(crate) fn report_hex(label: &[u8], value: u64) {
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
