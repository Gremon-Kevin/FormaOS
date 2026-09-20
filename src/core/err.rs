// src/core/err.rs 闁?FormaOS 缂備胶鍠嶇粩鎾煥濞嗘帩鍤栭柟韬插劚閹诧繝宕抽…鎺旂P6 鐎殿喗娲栭崣鍡涙晬?//
// 閻犱焦宕橀鎼佸储閻斿嘲鐏熼柨?//   闁瑰瓨鍔曟慨娑氭崉椤栨氨绐為梻鍫熺懇缁垶鏁嶅☉妯镐杭閻?/ 闂傚嫬绉舵?/ 閺夊牆婀遍弲顐ゆ崉椤栨氨绐為柡鍕劤缁憋繝骞庨妷銉﹀暈闁靛棗鍊规晶宥夊嫉婢跺﹤鏁堕柡宥呮啞鑶╅柛褎顨堝▓鎴︽煥濞嗘帩鍤栭柟缁樺姉閵?
//   蹇呴』璧版湰妯″潡??report/degrade/warn锛岀姝㈡暎钀借８瀛楃涓层€傞敊璇爜闆嗕腑鏋氫妇锛?//   渚夸 ?grep銆佽剼鏈粺璁′笌鐢ㄦ埛鎬佽瘖鏂??//
// 闁告帒妫涚悮顐ゆ嫚椤撴繄鐤呴柨?//   report(code, msg)  闁炽儲鏌￠埀?濞戞挸绉磋ぐ鏌ュ箒閵忕媭妲?/ 闁告梻鍠曢崗妯肩磽閸濆嫨浜奸柨娑欎亢椤曟氨鎹勯姘辩獮濞戞挸绉磋ぐ鏌ユ偨椤帞绀夌紒顖濆吹缁椽姊藉鍥崜闁瑰瓨鐗楃€氬棛绱掑┑鍥ㄦ儥濞达絾鍤庨埀?//   degrade(code, msg) 闁炽儲鏌￠埀?闂傚嫬绉舵鍥ㄦ媴閸℃顫犻柤铏灊缁盯宕ｉ婊勬殢闁挎稒鑹惧ú鏍焻閳ь剟宕氭０浣虹У闁煎疇妫勬慨蹇曟崉椤栨氨绐為柨娑樼墕椤?TSC闁愁偅澧綢T闁挎稑顦埀?//   warn(code, msg)    闁炽儲鏌￠埀?闂傚牏鍋犻崵褔宕ㄩ挊澶岀＝閻㈩垶娼荤槐鎵磼瑜忛悽缁樻交閹邦垼鏀介柨娑樺缁海鎷嬮弶璺ㄧЭ闁?//
// 閺夊牊鎸搁崵顓㈡晬?//   闁告劖鐟ラ崣?dmesg 闁绘粠鍨伴懜鎵磽閹惧啿鏆遍柨娑樻耿OG_ERR / LOG_WARN / LOG_NOTICE闁挎稑顧€缁辨繈鎮?klog 婵?100ms
//   鎵归噺鍒峰埌涓插彛锛涚敤鎴锋€佺??syslog(103) 璇诲彇銆傛牸寮忕粺涓€涓猴細
//     [err:<TAG>] <msg>

use crate::dmesg;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
/// 闆嗕腑瀹氫箟鐨勫唴鏍搁敊璇爜銆傛柊澧炴椂蹇呴』鍚屾 tag_of()??
pub enum Code {
    ClkTscCalib,
    /// 鏃堕挓锛歍SC 鏍″噯澶辫触锛堟棤 delta / 棰戠巼寮傚父 ?
    /// 鏃堕挓锛氭湰 ?APIC timer 涓嶅彲鐢紙鏍″噯鎴栬噦瑁呭け璐ワ??
    ClkApicTimer,
    /// 鏃堕挓锛欰PIC one-shot 涓嶅彲鐢ㄦ椂闄嶇骇 ??PIT 鍥哄 ?tick
    ClkPitFallback,
    /// 鏃堕挓锛氬畾鏃跺櫒 ??deadline 婧㈠??/ 闈炴硶鍙傛 ??
    ClkTimerInvalid,
    IrqIoapicMissing,
    /// 濞戞搩鍘介弻鍥晬濮濅竸DT 闁?IOAPIC 闁哄绱曞ú浼存晬鐏炵瓔妯嗛悹浣稿綖閼垫垿寮婵堢憹闁告瑯鍨甸惌楣冩偨閹插绀勫ǎ鍥ㄧ箖鐎垫梹娼娆惧殑闁?
    /// 濞戞搩鍘介弻鍥晬濞嗙硺APIC 闂佹彃绉撮悾楣冨触閹达絻鈧啰绱撻弽顐熸煠濠㈡儼绮剧憴?
    IrqIoapicRoute,
    /// 涓柇锛?259 灞忚斀澶辫??
    IrqPicMask,
    /// 涓柇锛欼OAPIC 寮曡剼宸茶鍗犵??
    IrqPinBusy,
    /// SMP锛欰P 涓婄嚎瓒呮 ??
    SmpApTimeout,
    /// SMP锛氫翰鍜屾寚瀹氫簡涓嶅瓨鍦ㄧ ?CPU
    SmpAffinityCpu,
    /// SMP锛氱嚎绋嬭縼绉诲け璐ワ紙鐩爣闃熷垪涓嶅彲鐢級
    SmpMigrate,
    /// 绾跨▼锛歝lone 澶辫 ?
    ThreadClone,
    /// 绾跨▼锛歍LS 鍒嗛厤澶辫触
    TlsAlloc,
    /// 閻庣懓顦崣蹇涙晬濞嗙爡U 濞戞挸绉甸弫顕€骞?SMEP
    SecSmepUnavail,
    /// 閻庣懓顦崣蹇涙晬濞嗙爡U 濞戞挸绉甸弫顕€骞?SMAP
    SecSmapUnavail,
    /// 瀹夊叏锛欳PU 涓嶆敮 ??NXE锛堥〉涓嶅彲鎵ц浣嶏??
    SecNxUnavail,
    /// 閻庣懓顦崣蹇涙晬濮濈晝rotect 闁衡偓鐠哄搫鐓傞梻鍫㈠仦绾爼寮堕崘顔筋€欑紓浣稿閹?
    SecMprotectInvalid,
    /// 鐎殿喖鍊搁悥鍫曟晬?DE 闂傚嫨鍊濆ù?
    ExcDe,
    /// 寮傚父锛?NM 璁惧涓嶅彲鐢紙FPU 鎯版€ф仮澶嶅紓甯歌矾寰勶 ?
    ExcNm,
    /// 寮傚父锛?DB 璋冭 ?
    ExcDb,
    /// 寮傚父锛?NMI 涓嶅彲灞忚斀涓??
    ExcNmi,
    /// 寮傚父锛?BP 鏂 ?
    ExcBp,
    /// 寮傚父锛?OF 婧㈠??
    ExcOf,
    /// 寮傚父锛?BR 杈圭晫瓒婄 ??
    ExcBr,
    /// 寮傚父锛?UD 闈炴硶鎸囦 ??
    ExcUd,
    /// 寮傚父锛?DF 鍙岄噸鏁呴 ??
    ExcDf,
    /// 鐎殿喖鍊搁悥鍫曟晬?TS 闂傚牏鍋炵涵?TSS
    ExcTs,
    /// 寮傚父锛?NP 娈典笉瀛樺 ?
    ExcNp,
    /// 鐎殿喖鍊搁悥鍫曟晬?SS 闁哄秴鐗婇宀勬煥濞嗘帩鍤?
    ExcSs,
    ExcGp,
    /// 寮傚父锛?GP 閫氱敤淇濇姢锛堝 ?ring-3 闈炴硶璁块棶 ?
    ExcPf,
    // 鐎殿喖鍊搁悥鍫曟晬?PF 缂傚倹妞介妴澶愭晬閸繃鍎?ring-3 濞戞挸绉磋ぐ鑼喆閿濆棛鈧晫鎷嬮崸妤侊紪闁?
}

const fn tag_of(code: Code) -> &'static str {
    match code {
        Code::ClkTscCalib => "CLK_TSC_CALIB",
        Code::ClkApicTimer => "CLK_APIC_TIMER",
        Code::ClkPitFallback => "CLK_PIT_FALLBACK",
        Code::ClkTimerInvalid => "CLK_TIMER_INVALID",
        Code::IrqIoapicMissing => "IRQ_IOAPIC_MISSING",
        Code::IrqIoapicRoute => "IRQ_IOAPIC_ROUTE",
        Code::IrqPicMask => "IRQ_PIC_MASK",
        Code::IrqPinBusy => "IRQ_PIN_BUSY",
        Code::SmpApTimeout => "SMP_AP_TIMEOUT",
        Code::SmpAffinityCpu => "SMP_AFFINITY_CPU",
        Code::SmpMigrate => "SMP_MIGRATE",
        Code::ThreadClone => "THREAD_CLONE",
        Code::TlsAlloc => "TLS_ALLOC",
        Code::SecSmepUnavail => "SEC_SMEP_UNAVAIL",
        Code::SecSmapUnavail => "SEC_SMAP_UNAVAIL",
        Code::SecNxUnavail => "SEC_NX_UNAVAIL",
        Code::SecMprotectInvalid => "SEC_MPROTECT_INVALID",
        Code::ExcDe => "EXC_DE",
        Code::ExcNm => "EXC_NM",
        Code::ExcDb => "EXC_DB",
        Code::ExcNmi => "EXC_NMI",
        Code::ExcBp => "EXC_BP",
        Code::ExcOf => "EXC_OF",
        Code::ExcBr => "EXC_BR",
        Code::ExcUd => "EXC_UD",
        Code::ExcDf => "EXC_DF",
        Code::ExcTs => "EXC_TS",
        Code::ExcNp => "EXC_NP",
        Code::ExcSs => "EXC_SS",
        Code::ExcGp => "EXC_GP",
        Code::ExcPf => "EXC_PF",
    }
}

const MAX_MSG: usize = 180; // dmesg 闁告娲樺?192B闁挎稑鐬奸弳鈧柛鎴濇惈婢х姷绱撻埀顒佹媴濞嗘挸娅?

pub fn report(code: Code, msg: &str) {
/// 闁圭柉澹堥ˉ濠囩嵁鐠哄搫鏅搁柛?dmesg闁挎稒鐡猍err:<TAG>] <msg>`闁挎稑鐬兼鍥礆?LOG_ERR闁?/// 濞寸姾顔婄紞宥嗙▔婵犱胶鐟撻柡鍌氭搐瑜拌尙鎷崘顏呮殢闁挎稑鐗呴懙鎴﹀棘椤撴壕鍋撴担鐟扮槷闂佸じ闄嶉埀顑跨閹酣宕濋妸锔斤紞闁哄牏鍣︾槐姘舵晬鐏炵偓锟ラ柛顐㈡閸ㄥ酣鏌婂鍐ｅ亾?
    emit(dmesg::LOG_ERR, code, msg);
}

pub fn degrade(code: Code, msg: &str) {
/// 闄嶇骇璺緞锛氱骇 ??LOG_WARN锛岃涔夈€屽洖閫€鍙敤銆嶃€?
    emit(dmesg::LOG_WARN, code, msg);
}

pub fn warn(code: Code, msg: &str) {
/// 闈炶嚧鍛借鍛婏細绾у ?LOG_NOTICE??
    emit(dmesg::LOG_NOTICE, code, msg);
}

fn emit(level: u8, code: Code, msg: &str) {
    let tag = tag_of(code);
    // "[err:" (5) + tag + "] " (2) + msg
    let mut buf = [0u8; MAX_MSG];
    let mut p = 0usize;
    buf[p] = b'[';
    p += 1;
    buf[p..p + 4].copy_from_slice(b"err:");
    p += 4;
    let tagb = tag.as_bytes();
    let n = tagb.len().min(MAX_MSG.saturating_sub(p + 2));
    buf[p..p + n].copy_from_slice(&tagb[..n]);
    p += n;
    buf[p] = b']';
    p += 1;
    buf[p] = b' ';
    p += 1;
    let mb = msg.as_bytes();
    let m = mb.len().min(MAX_MSG.saturating_sub(p));
    buf[p..p + m].copy_from_slice(&mb[..m]);
    p += m;
    let text = core::str::from_utf8(&buf[..p]).unwrap_or("[err] invalid");
    dmesg::log(level, text);
    // dmesg ring锛坰yslog 103 鍙锛? 涓插彛鍚屾鐩村啓锛氶敊??闄嶇骇浣庨锛屽繀椤诲疄鏃?    // 鍙锛屼笉渚濊??tick 寮傛 ?drain锛堝紓甯?杩涚▼缁堟涓婁笅鏂囬 ??tick 鏃跺簭涓嶅彲闈狅級 ??
    crate::idt::serial_line(text);
}
