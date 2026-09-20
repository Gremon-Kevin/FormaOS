//! Minimal LZ4 block-format compressor / decompressor (no_std).
//!
//! 婵犵數鍋為幐鑽ゅ枈瀹ュ洨鐭欓柟杈剧畱閼稿綊鏌熺紒銏犳灈闁告劏鍋撶紓鍌欑椤戝懘鎮樺┑鍫㈠崥闁告挆鍛紳闂佺鏈〃鍡椻枍閸℃稒鐓熸い鎰剁悼閻鏌熷畡鐗堝櫧闁圭懓瀚版俊鎼佹晜閼恒儺鍚傞梻鍌欑劍鐎笛呯矙閹烘鍤屽Δ锝呭枤閺?4 KiB 闂傚倷绀侀幉锟犳偋閺囥垺鍊舵繝闈涱儏缁犳牠鏌￠崶鈺佹瀭濞存粍绮撳濠氬醇閻旇　妫╃紓渚囧枤閺佸寮诲☉婊庢Ъ濡炪們鍔岄幊鎰板极椤曗偓瀹曞爼鍩￠崘顏庣闯闂備礁纾幊鎾惰姳闁秴纾?//! 闂傚倷绀侀幖顐ょ矓閸洖鍌ㄧ憸蹇撐ｉ幇鏉跨労闁告劦浜栭弸鏍⒑缂佹ê鐏︽い顓炴喘瀹曡绺介崨濠勫幈?LZ4 block闂?//!   闂備胶鎳撻崥瀣焽濞嗘垶宕查柟鐗堟緲閸?= token | 闂備浇顕х€涒晝绮欓幒妞尖偓鍐╃節閸屻倗鍔锋繛瀵稿帶閻°劑鎮?| match-offset(LE16) | 闂傚倸鍊搁崐鐢稿磻閹剧粯鐓曟い顓熷灥閺嬫稒銇勯弬鍖¤含闁哄瞼鍠撻崰濠偽熺紒妯煎絽闂備焦妞块崑鍕矓閸洖鐒垫い鎺嶈兌閳洘銇勯妸銉Ч濞ｅ洤锕、姗€濮€閻樺吀绱?//!   token 婵?4 婵?= 闂備浇顕х€涒晝绮欓幒妞尖偓鍐╃節閸屻倗鍔锋繛瀵稿帶閻°劑鎮￠崒鐐靛彄闁搞儯鍔庨埊鏇熸叏閿濆棗濮嶆鐐寸墬濞煎繘骞戦幇闈涙倛缂?5 => 闂傚倷绀侀幉锟犳嚌閹屾僵闁挎柨澧介悳?255 缂傚倸鍊风欢姘辨兜閹间礁鍨傞柣妤€鐗婇崣蹇涙煟閹邦剚鎯堢紒鐘劦閺屽秵娼幏灞藉帯濠电偛鍚嬪Λ鍐蓟?//!   token 婵?4 婵?= 闂傚倷绀侀幉锟犳偋閺囩姷绀婂┑鐘叉搐閸屻劑鏌曢崼婵愭Ч闁抽攱鍔欓弻娑⑩€﹂幋婵囩亪濡?- 4闂?5 => 闂傚倷绀侀幉锟犳嚌閹屾僵闁挎柨澧介悳?255 缂傚倸鍊风欢姘辨兜閹间礁鍨傞柣妤€鐗婇崣蹇涙煟閹邦剚鎯堢紒鐘劦閺屽秵娼幏灞藉帯濠电偛鍚嬪Λ鍐蓟?//! 闂傚倷绀侀幖顐︽偋濠婂牆纾婚柛鏇ㄥ弨婵櫕銇勯幘鍗炵仼缂佲偓閸℃ü绻嗛柕鍫濆€告禍楣冩偡濠婂嫬惟闁搞儜鍐綁濠电姰鍨煎▔娑㈡晝閿曞倸绠洪柣鏂垮悑閳锋帡鏌涢锝団槈闁诲繑鐓￠弻娑㈡晲閸℃ǜ浠㈤梺杞扮缁夌懓鐣锋總鍛婂亜闂傚牃鏅犻悰?match闂傚倷鐒︾€笛呯矙閹次诲洭顢橀姀鐘靛姦?
const HASH_BITS: usize = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MIN_MATCH: usize = 4;
const MAX_DIST: usize = 65535;

#[inline(always)]
fn hash4(v: u32) -> usize {
    (v.wrapping_mul(2654435761) >> (32 - HASH_BITS)) as usize
}

pub fn compress_max(src: &[u8], dst: &mut [u8], cap: usize) -> usize {
/// 闂傚倷绀侀幉锟犳晪濡炪倖鍨靛ú銊ф?`src` 闂?`dst`闂傚倷绶氬褍螞濡ゅ懎纾归柣锝呮湰瀹曟煡鏌熸潏鍓х暠闁绘劕锕弻锝夊箛椤撶偟绁风紓浣规煥婢х晫妲愰幘璇茬＜婵°倓鐒﹂悵鏃堟⒑閻戔晛顫掗柛銉ｅ妼濞堢喖姊虹粙鎸庢拱缂佸甯掗埢鎾诲醇閺囩喓鍙? 闂備浇宕甸崑鐐电矙韫囨稑绀夐幖娣妼妗呭┑顔筋焾濞夋稓绱掗埡鍛厱婵炲棗绉撮崝銈夋煟閻斿摜绠炵€?`cap`闂傚倷鐒︾€笛呯矙閹达附鍋嬮柛娑卞灣缁犳柨顭块懜闈涘闁活厽顨嗛妵鍕冀閵娿劌顥濈紓浣规煥婢х晫妲?缂傚倸鍊搁崐鎼佸磹瑜版帒绠伴柟闂寸閻ゎ噣鏌熺粙鎸庢崳闁崇粯姊婚埀顒€绠嶉崕閬嶆偋閸℃稑绐楅柡鍥ュ灪閻撱儲绻涢幋鐑囦緵婵℃彃鐖奸弻?/// 闂備浇宕垫慨鎾敄閸涙潙鐤ù鍏兼綑閺嬩線鏌曢崼婵愭Ц婵☆偅锕㈤弻锝夋偄缁嬫妫嗛柣搴ｆ嚀椤︻垵褰侀梺鎼炲劘閸斿海绮诲鑸电厽?`cap >= src.len() + src.len()/255 + 16`闂傚倷鐒︾€笛呯矙閹存繐鑰挎い锝傚亾4 闂傚倷绀侀幖顐︽偋閸愵喖纾婚柟鍓х帛閻撴洜鎲稿鍥ㄥ床閻庯綆鍓涚粻鏃堟煕瀹€鈧崑鐐哄磻閳哄啠鍋撻崗澶婁壕闁诲函缍嗛崜娑⑺囬锔解拺?
    let n = src.len();
    if n < MIN_MATCH {
        let need = 1 + n + n / 255;
        // 闂傚倷鑳堕崕鐢稿疾濞戙垺鍋ら柕濞у嫭娈伴梺鍦檸閸犳牠寮告笟鈧弻鈩冨緞鐎ｎ亞浠搁梺绋款儍閸庣敻骞冨Δ鈧埥澶娾枎濡崵鏉规繝鐢靛仱濡潡宕￠幎钘夎摕鐎光偓閸愵亞鏉搁柣搴€ラ崘褍顥?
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
    // table (swap_out_pass serializes under the process table lock, and
    // compress is never re-entered concurrently).
    static mut TABLE: [usize; HASH_SIZE] = [0usize; HASH_SIZE];
    let table = unsafe { &mut *core::ptr::addr_of_mut!(TABLE) };
    let mut ip = 0usize;
    let mut anchor = 0usize;
    let mut op = 0usize;

    let mut guard = 0usize;
    while ip + MIN_MATCH <= n {
        guard += 1;
        if guard > n * 2 + 64 { return 0; }
        let v = u32::from_le_bytes([src[ip], src[ip + 1], src[ip + 2], src[ip + 3]]);
        let h = hash4(v);
        let refp = table[h];
        table[h] = ip;
        let dist_ok = refp != 0 && ip > refp && ip - refp <= MAX_DIST;
        if dist_ok && src[refp..refp + MIN_MATCH] == src[ip..ip + MIN_MATCH] {
            let mut mlen = MIN_MATCH;
            // 闂傚倷绀佸﹢閬嶅极閹间礁纾婚柟鍓у仺閳ь剚甯″畷濂稿即閻斿弶瀚婚梻浣稿閻撳牓宕伴弽顓熷亯闂侇剙绉甸埛鎴︽煛婢跺孩纭堕柍璇茬灱缁辨帗娼忛妸褎鍣板┑顔硷梗缁瑩鐛崶顒夋晢闁逞屽墴閹繝骞嬮敂鐣屽幈?LZ4 闂傚倷绀侀幉锟犳偡椤栫偛鍨傜€规洖娲﹂～鏇熴亜韫囨挾澧涢柛搴⒚湁闁挎繂鐗婇ˉ澶愭煟閿曞倷鎲鹃柡灞剧洴婵＄兘鏁傞悾宀€鈻忛梻浣告憸閸嬬偤骞愰幎钘夋瀬鐎广儱妫楃欢鐐烘煕椤愶綀澹樺ù?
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
            // 闂傚倷绀侀幉锟犮€冮崼鐔稿弿鐎规洖娲ㄧ粈濠囨煕濞戝崬鏋涙い鏇憾閺岀喎鈻撻崹顔界亾闂佸搫妫崜鐔煎蓟閵娿儮妲堟繛鍡樏慨濉穔en + 闂備浇顕х€涒晝绮欓幒妞尖偓鍐╃節閸屻倗鍔锋繛瀵稿帶閻°劑鎮￠崒鐐靛彄闁搞儯鍔嶉悡銉╂煃闁垮澧甸柟?+ 闂備浇顕х€涒晝绮欓幒妞尖偓鍐╃節閸屻倗鍔锋繛瀵稿帶閻°劑鎮?+ offset + 闂傚倷绀侀幉锟犳偋閺囩姷绀婂┑鐘叉搐閸屻劑鏌曢崼婵愭Ц缂佺姰鍎甸弻宥嗘姜閹峰苯鍘″┑鐐插悑濡啴寮?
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
                let mut l = lit_len - 15; // token 闂佽娴烽幊鎾诲箟闄囬妵鎰板礃椤旇偐鐣?15闂傚倷鐒︾€笛呯矙閹达箑瀚夋い鎺嶇劍濞呯娀鎮归幁鎺戝婵炲矈浜弻锟犲炊閳轰椒绮跺┑鐐村毆閸涱垳锛濋梺绋挎湰缁嬫挻鏅堕柆宥嗙厽闁哄秲鍔庨惌瀣煙瀹勭増鍣归柍璇查叄楠炴﹢鎼归顐＄敾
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
                let mut m = mval - 15; // token 闂佽娴烽幊鎾诲箟闄囬妵鎰板礃椤旇偐鐣?15闂傚倷鐒︾€笛呯矙閹达箑瀚夋い鎺嶇劍濞呯娀鎮归幁鎺戝婵炲矈浜弻锟犲炊閳轰椒绮跺┑鐐村毆閸涱垳锛濋梺绋挎湰缁嬫挻鏅堕柆宥嗙厽闁哄秲鍔庨惌瀣煙瀹勭増鍣归柍璇查叄楠炴﹢鎼归顐＄敾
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
    // 闂備浇顕х换鎰崲閹达箑纾跨€规洖娲╂慨铏亜閹惧崬鐏╃紒鈧崱妯圭箚闁靛牆鎷嬮崕鎴犵磼閹邦収娈滈柡灞剧洴楠炴﹢顢涘☉娆戝絻缂傚倸鍊哥粔鐢稿垂瑜版帒鐒垫い鎺嶈兌閳洘銇勯妸銉伐妞ゎ厼娲︾€佃偐鈧稒顭囬崢鎺楁椤愩垺鎼愭い鎴濆€垮畷?
    let need = 1 + if lit_len >= 15 { 1 + lit_len / 255 + 1 } else { 0 } + lit_len;
    if op + need > cap || op + need > dst.len() {
        return 0;
    }
    let lit_tok = if lit_len >= 15 { 15usize } else { lit_len };
    dst[op] = (lit_tok as u8) << 4;
    op += 1;
    if lit_tok == 15 {
        let mut l = lit_len - 15; // token 闂佽娴烽幊鎾诲箟闄囬妵鎰板礃椤旇偐鐣?15闂傚倷鐒︾€笛呯矙閹达箑瀚夋い鎺嶇劍濞呯娀鎮归幁鎺戝婵炲矈浜弻锟犲炊閳轰椒绮跺┑鐐村毆閸涱垳锛濋梺绋挎湰缁嬫挻鏅堕柆宥嗙厽闁哄秲鍔庨惌瀣煙瀹勭増鍣归柍璇查叄楠炴﹢鎼归顐＄敾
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
/// 闂備浇宕甸崰鎰版偡鏉堚晛绶ら柣锝呮湰閺?`src` 闂?`dst`闂傚倷鐒︾€笛呯矙閹存繍鐒藉┑澶屽鞍t` 闂傚倸顭崑鍕洪妶澶婄疇婵せ鍋撳┑锛勵棎缁犳盯寮撮悢绋垮姎闂備礁鎲￠崝鏇炍熸繝鍌ょ€舵い鏇楀亾闁诡喗顨婇幃鐑芥偋閸絿顢呴梻浣筋潐閸庢娊濡剁粙璺ㄦ殾婵°倕鎳庢儫闂佸疇妗ㄧ粈浣规叏閵堝鐓涘璺猴功婢ф盯鏌熼崨濠冨€愮€规洜鏁婚、姗€濮€閳╁啯鐝┑鐘灱濞夋盯鎮ч崘顔肩；闁规崘顕х壕鍏肩箾閹寸儐鐒藉ù婊愮秮濮婃椽宕ㄦ繝鍐ｆ嫽闂佸摜濮靛ú婊堝箲閵忋倕绠ｉ柨鏇楀亾闁?true闂?
    let n = src.len();
    let mut ip = 0usize;
    let mut op = 0usize;

    while ip < n {
        let token = src[ip] as usize;
        ip += 1;
        let mut lit = token >> 4;
        // 闂備浇顕х€涒晝绮欓幒妞尖偓鍐╃節閸屻倗鍔锋繛瀵稿帶閻°劑鎮￠崒鐐靛彄闁搞儜灞藉壃闂?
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
        // 闂傚倸鍊烽悞锕併亹閸愵亞鐭撶痪鎯ь儍娴滃綊鏌￠崘銊у缂佺媭鍨堕弻锝夊Χ鎼达紕浠銈忓瘜閸ｏ綁寮婚妸銉㈡婵☆垳鍘ч。娲偡濠婂懎顣奸柣鎿勭節楠?src 婵?dst 闂傚倷绀侀幉锟犳偋濡も偓椤啴鎸婃竟鈺傜洴瀹曠螖娴ｅ搫甯撻柣搴＄畭閸庨亶骞婃惔锝囩鐎光偓閸曨剛鍙嗗┑鐐村灦閿曗晛危閸洘鐓?
            dst[op] = dst[op - off];
            op += 1;
        }
    }
    true
}
