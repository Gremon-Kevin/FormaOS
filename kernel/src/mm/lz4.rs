//! Minimal LZ4 block-format compressor / decompressor (no_std).
//!
//! ????? no_std ?????? LZ4 ?????????
use core::sync::atomic::{AtomicUsize, Ordering};

const HASH_BITS: usize = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MIN_MATCH: usize = 4;
const MAX_DIST: usize = 65535;

#[inline(always)]
fn hash4(v: u32) -> usize {
    (v.wrapping_mul(2654435761) >> (32 - HASH_BITS)) as usize
}

pub fn compress_max(src: &[u8], dst: &mut [u8], cap: usize) -> usize {
/// 解码：从 `src` 解压到 `dst`，返回写入字节数。LZ4 块格式。
    let n = src.len();
    if n < MIN_MATCH {
        let need = 1 + n + n / 255;
        // 令牌解析：高 4 位 lit_len，低 4 位 match_len。
        if need > cap || need > dst.len() {
            return 0;
        }
        let tok = if n >= 15 { 15u8 } else { n as u8 };
        dst[0] = tok << 4;
        let mut op = 1usize;
        let mut l = n;
        if tok == 15 {
            while l >= 255 {
                dst[op] = 255;
                op += 1;
                l -= 255;
            }
            dst[op] = l as u8;
            op += 1;
        }
        dst[op..op + n].copy_from_slice(src);
        return op + n;
    }

    // 32KB stack array overflows the small kernel syscall stack; use a static
    // table. Compressors may now run concurrently (swap-out compression happens
    // outside the process-table lock), so the table is a relaxed AtomicUsize
    // array: a stale/overwritten entry can only feed a *candidate* offset, and
    // every hit is re-validated against `src` below, so a race costs compression
    // ratio but can never produce an invalid stream.
    static TABLE: [AtomicUsize; HASH_SIZE] = [const { AtomicUsize::new(0) }; HASH_SIZE];
    let table = &TABLE;
    let mut ip = 0usize;
    let mut anchor = 0usize;
    let mut op = 0usize;

    let mut guard = 0usize;
    while ip + MIN_MATCH <= n {
        guard += 1;
        if guard > n * 2 + 64 { return 0; }
        let v = u32::from_le_bytes([src[ip], src[ip + 1], src[ip + 2], src[ip + 3]]);
        let h = hash4(v);
        let refp = table[h].load(Ordering::Relaxed);
        table[h].store(ip, Ordering::Relaxed);
        let dist_ok = refp != 0 && ip > refp && ip - refp <= MAX_DIST;
        if dist_ok && src[refp..refp + MIN_MATCH] == src[ip..ip + MIN_MATCH] {
            let mut mlen = MIN_MATCH;
            // 扩展 lit_len：额外字节累加 255 直到非 255。
            while ip + mlen < n
                && mlen < 65535 + 255
                && src[refp + mlen] == src[ip + mlen]
            {
                mlen += 1;
            }
            let lit_len = ip - anchor;
            let mval = mlen - MIN_MATCH;
            let lit_tok = if lit_len >= 15 { 15usize } else { lit_len };
            let m_tok = if mval >= 15 { 15usize } else { mval };
            let need = 1
            // 扩展 match_len：额外字节累加 255。
                + if lit_tok == 15 { 1 + lit_len / 255 + 1 } else { 0 }
                + lit_len
                + 2
                + if m_tok == 15 { 1 + mval / 255 + 1 } else { 0 };
            if op + need > cap || op + need > dst.len() {
                return 0;
            }
            dst[op] = ((lit_tok as u8) << 4) | (m_tok as u8);
            op += 1;
            if lit_tok == 15 {
                let mut l = lit_len - 15; // token 上限 15，超出续字节。
                while l >= 255 {
                    dst[op] = 255;
                    op += 1;
                    l -= 255;
                }
                dst[op] = l as u8;
                op += 1;
            }
            dst[op..op + lit_len].copy_from_slice(&src[anchor..anchor + lit_len]);
            op += lit_len;
            let dist = ip - refp;
            dst[op] = (dist & 0xff) as u8;
            dst[op + 1] = ((dist >> 8) & 0xff) as u8;
            op += 2;
            if m_tok == 15 {
                let mut m = mval - 15; // token 上限 15，超出续字节。
                while m >= 255 {
                    dst[op] = 255;
                    op += 1;
                    m -= 255;
                }
                dst[op] = m as u8;
                op += 1;
            }
            ip += mlen;
            guard += 1;
            anchor = ip;
        } else {
            ip += 1;
        }
    }

    let lit_len = n - anchor;
    // 拷贝匹配：安全边界检查后逐字节拷贝。
    let need = 1 + if lit_len >= 15 { 1 + lit_len / 255 + 1 } else { 0 } + lit_len;
    if op + need > cap || op + need > dst.len() {
        return 0;
    }
    let lit_tok = if lit_len >= 15 { 15usize } else { lit_len };
    dst[op] = (lit_tok as u8) << 4;
    op += 1;
    if lit_tok == 15 {
        let mut l = lit_len - 15; // token 上限 15，超出续字节。
        while l >= 255 {
            dst[op] = 255;
            op += 1;
            l -= 255;
        }
        dst[op] = l as u8;
        op += 1;
    }
    dst[op..op + lit_len].copy_from_slice(&src[anchor..anchor + lit_len]);
    op + lit_len
}

pub fn decompress(src: &[u8], dst: &mut [u8]) -> bool {
/// 编码：把 `src` 压缩到 `dst`，返回写入字节数。
    let n = src.len();
    let mut ip = 0usize;
    let mut op = 0usize;

    while ip < n {
        let token = src[ip] as usize;
        ip += 1;
        let mut lit = token >> 4;
        // 令牌与续字节写入。
        if lit == 15 {
            loop {
                if ip >= n {
                    return false;
                }
                let b = src[ip] as usize;
                ip += 1;
                lit += b;
                if b != 255 {
                    break;
                }
            }
        }
        if op + lit > dst.len() || ip + lit > n {
            return false;
        }
        dst[op..op + lit].copy_from_slice(&src[ip..ip + lit]);
        op += lit;
        ip += lit;
        if ip >= n {
            break;
        }
        if ip + 2 > n {
            return false;
        }
        let off = src[ip] as usize | ((src[ip + 1] as usize) << 8);
        ip += 2;
        if off == 0 || off > op {
            return false;
        }
        let mut mlen = (token & 0xf) + MIN_MATCH;
        if token & 0xf == 15 {
            loop {
                if ip >= n {
                    return false;
                }
                let b = src[ip] as usize;
                ip += 1;
                mlen += b;
                if b != 255 {
                    break;
                }
            }
        }
        if op + mlen > dst.len() {
            return false;
        }
        for _ in 0..mlen {
        // 逐字节拷贝 src 到 dst。
            dst[op] = dst[op - off];
            op += 1;
        }
    }
    true
}
