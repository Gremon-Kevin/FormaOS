//! Minimal LZ4 block-format compressor / decompressor (no_std).
//!
//! 娓氭稑鍞撮弽绋垮竾缂傗晜鐫滄担璺ㄦ暏閿涙艾顕?4 KiB 閸栧灝鎮曟い闈涗粵閸ф甯囩紓鈹库偓?//! 閺嶇厧绱℃稉鐑樼垼閸?LZ4 block閿?//!   鎼村繐鍨?= token | 鐎涙娼伴柌?| match-offset(LE16) | 闂€鍨閹碘晛鐫嶇€涙濡垾?//!   token 妤?4 娴?= 鐎涙娼伴柌蹇涙毐鎼达讣绱?5 => 閸氬氦绐?255 缁鳖垰濮為幍鈺佺潔閿?//!   token 娴?4 娴?= 閸栧綊鍘ら梹鍨 - 4閿?5 => 閸氬氦绐?255 缁鳖垰濮為幍鈺佺潔閿?//! 閺堫偄绨崚妤€褰ч張澶婄摟闂堛垽鍣洪敍鍫熸￥ match閿涘鈧?
const HASH_BITS: usize = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MIN_MATCH: usize = 4;
const MAX_DIST: usize = 65535;

#[inline(always)]
fn hash4(v: u32) -> usize {
    (v.wrapping_mul(2654435761) >> (32 - HASH_BITS)) as usize
}

pub fn compress_max(src: &[u8], dst: &mut [u8], cap: usize) -> usize {
/// 閸樺缂?`src` 閸?`dst`閵嗗倽绻戦崶鐐插竾缂傗晛鐡ч懞鍌涙殶閿? 鐞涖劎銇氶弨鍙ョ瑝鏉?`cap`閿涘牅绗夐崣顖氬竾缂?缂傛挸鍟挎稉宥堝喕閿涘鈧?/// 鐠嬪啰鏁ら弬鐟扮安娣囨繆鐦?`cap >= src.len() + src.len()/255 + 16`閿涘湢Z4 閺堚偓閸у繋绗傞悾宀嬬礆閵?
    let n = src.len();
    if n < MIN_MATCH {
        let need = 1 + n + n / 255;
        // 閻╁瓨甯撮弫鏉戞健鐎涙娼伴柌蹇嬧偓?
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

    let mut table = [0usize; HASH_SIZE];
    let mut ip = 0usize;
    let mut anchor = 0usize;
    let mut op = 0usize;

    while ip + MIN_MATCH <= n {
        let v = u32::from_le_bytes([src[ip], src[ip + 1], src[ip + 2], src[ip + 3]]);
        let h = hash4(v);
        let refp = table[h];
        table[h] = ip;
        let dist_ok = refp != 0 && ip.wrapping_sub(refp) <= MAX_DIST;
        if dist_ok && src[refp..refp + MIN_MATCH] == src[ip..ip + MIN_MATCH] {
            let mut mlen = MIN_MATCH;
            // 閹电偓娓堕梹鍨爱闁板稄绱欓梽鎰煑閸?LZ4 閸欘垳绱惍浣藉瘱閸ユ潙鍞撮敍澶堚偓?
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
            // 閸楃姳缍呮导鎵暬閿涙oken + 鐎涙娼伴柌蹇斿⒖鐏?+ 鐎涙娼伴柌?+ offset + 閸栧綊鍘ら幍鈺佺潔閵?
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
                let mut l = lit_len - 15; // token 瀹告彃鎯?15閿涘本澧跨仦鏇炲涧缂傛牜鐖滄担娆撳櫤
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
                let mut m = mval - 15; // token 瀹告彃鎯?15閿涘本澧跨仦鏇炲涧缂傛牜鐖滄担娆撳櫤
                while m >= 255 {
                    dst[op] = 255;
                    op += 1;
                    m -= 255;
                }
                dst[op] = m as u8;
                op += 1;
            }
            ip += mlen;
            anchor = ip;
        } else {
            ip += 1;
        }
    }

    let lit_len = n - anchor;
    // 鐏忔儳绨崚妤嬬窗閸撯晙缍戠€涙娼伴柌蹇嬧偓?
    let need = 1 + if lit_len >= 15 { 1 + lit_len / 255 + 1 } else { 0 } + lit_len;
    if op + need > cap || op + need > dst.len() {
        return 0;
    }
    let lit_tok = if lit_len >= 15 { 15usize } else { lit_len };
    dst[op] = (lit_tok as u8) << 4;
    op += 1;
    if lit_tok == 15 {
        let mut l = lit_len - 15; // token 瀹告彃鎯?15閿涘本澧跨仦鏇炲涧缂傛牜鐖滄担娆撳櫤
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
/// 鐟欙絽甯?`src` 閸?`dst`閿涘潉dst` 韫囧懘銆忕搾鍐差檮鐎瑰湱鎾奸崗銊╁劥鏉堟挸鍤敍澶堚偓鍌涘灇閸旂喕绻戦崶?true閵?
    let n = src.len();
    let mut ip = 0usize;
    let mut op = 0usize;

    while ip < n {
        let token = src[ip] as usize;
        ip += 1;
        let mut lit = token >> 4;
        // 鐎涙娼伴柌蹇嬧偓?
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
            }
            break; // 閺堫偄绨崚妤佹￥ match閵?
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
        // 闁插秴褰旈幏鐤閿涘牆褰查懗?src 娑?dst 閸栨椽妫块柌宥呭綌閿涘鈧?
            dst[op] = dst[op - off];
            op += 1;
        }
    }
    true
}
