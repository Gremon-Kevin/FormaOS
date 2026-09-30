use libc;

static mut LAST_STATUS: i32 = 0;

pub(crate) fn last_status() -> i32 {
    unsafe { LAST_STATUS }
}

pub(crate) fn set_last_status(s: i32) {
    unsafe { LAST_STATUS = s; }
}

/// 变量展开:$VAR / ${VAR} / $?(上一命令退出码)。
/// 在引号处理之前整行执行(与既有行为一致)。
pub(crate) fn expand_vars(src: &[u8], dst: &mut [u8]) -> usize {
    let mut o = 0usize;
    let mut i = 0usize;
    while i < src.len() {
        let c = src[i];
        if c == b'$' && i + 1 < src.len() {
            // $?
            if src[i + 1] == b'?' {
                let st = unsafe { LAST_STATUS };
                let mut nb = [0u8; 12];
                let n = crate::utils::i32_to_dec(st, &mut nb);
                let cp = n.min(dst.len().saturating_sub(o));
                dst[o..o + cp].copy_from_slice(&nb[..cp]);
                o += cp;
                i += 2;
                continue;
            }
            let braced = src[i + 1] == b'{';
            let mut j = i + 1 + if braced { 1 } else { 0 };
            let name_start = j;
            while j < src.len() {
                let b = src[j];
                if !(b.is_ascii_alphanumeric() || b == b'_') {
                    break;
                }
                j += 1;
            }
            let name = &src[name_start..j];
            if braced && j < src.len() && src[j] == b'}' {
                j += 1;
            }
            if !name.is_empty() {
                let mut key = [0u8; 64];
                let kn = name.len().min(63);
                key[..kn].copy_from_slice(&name[..kn]);
                key[kn] = 0;
                let mut val = [0u8; 256];
                let vn = unsafe { libsystem::forma_api::forma_getenv(key.as_ptr() as *const libc::c_char, val.as_mut_ptr() as *mut libc::c_char, val.len()) };
                if vn > 0 {
                    let vn = (vn as usize).min(val.len());
                    let cp = vn.min(dst.len().saturating_sub(o));
                    dst[o..o + cp].copy_from_slice(&val[..cp]);
                    o += cp;
                }
                i = j;
                continue;
            }
        }
        if o < dst.len() {
            dst[o] = c;
            o += 1;
        }
        i += 1;
    }
    o
}
