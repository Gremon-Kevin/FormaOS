// src/core/err.rs 闁?FormaOS 缂備胶鍠嶇粩鎾煥濞嗘帩鍤栭柟韬插劚閹诧繝宕抽…鎺旂P6 鐎殿喗娲栭崣鍡涙晬?//
// 閻犱焦宕橀鎼佸储閻斿嘲鐏熼柨?//   闁瑰瓨鍔曟慨娑氭崉椤栨氨绐為梻鍫熺懇缁垶鏁嶅☉妯镐杭閻?/ 闂傚嫬绉舵?/ 閺夊牆婀遍弲顐ゆ崉椤栨氨绐為柡鍕劤缁憋繝骞庨妷銉﹀暈闁靛棗鍊规晶宥夊嫉婢跺﹤鏁堕柡宥呮啞鑶╅柛褎顨堝▓鎴︽煥濞嗘帩鍤栭柟缁樺姉閵?
//   闊洤鎳橀妴蹇曟導閻楀牊鎷辨俊顖椻偓铏仴闁?report/degrade/warn闁挎稑鐬奸々锕€顫㈤姀鈩冩疇闁解偓閸婄噦绱悗娑欘殘椤戜焦绋夌仦鍌楀亾閸岀偞鏅╅悹鍥跺灣閻栨粓姊块崱鏇″幀闁哄鐭俊鍥晬?//   濞撴艾銇樼花?grep闁靛棔娴囬崜濂稿嫉椤掑倻鍩犻悹浣测偓鑼憿闁活潿鍔嶉崺娑㈠箑娴ｇ晫妲氶柡鍌ゅ幑閳?//
// 闁告帒妫涚悮顐ゆ嫚椤撴繄鐤呴柨?//   report(code, msg)  闁炽儲鏌￠埀?濞戞挸绉磋ぐ鏌ュ箒閵忕媭妲?/ 闁告梻鍠曢崗妯肩磽閸濆嫨浜奸柨娑欎亢椤曟氨鎹勯姘辩獮濞戞挸绉磋ぐ鏌ユ偨椤帞绀夌紒顖濆吹缁椽姊藉鍥崜闁瑰瓨鐗楃€氬棛绱掑┑鍥ㄦ儥濞达絾鍤庨埀?//   degrade(code, msg) 闁炽儲鏌￠埀?闂傚嫬绉舵鍥ㄦ媴閸℃顫犻柤铏灊缁盯宕ｉ婊勬殢闁挎稒鑹惧ú鏍焻閳ь剟宕氭０浣虹У闁煎疇妫勬慨蹇曟崉椤栨氨绐為柨娑樼墕椤?TSC闁愁偅澧綢T闁挎稑顦埀?//   warn(code, msg)    闁炽儲鏌￠埀?闂傚牏鍋犻崵褔宕ㄩ挊澶岀＝閻㈩垶娼荤槐鎵磼瑜忛悽缁樻交閹邦垼鏀介柨娑樺缁海鎷嬮弶璺ㄧЭ闁?//
// 閺夊牊鎸搁崵顓㈡晬?//   闁告劖鐟ラ崣?dmesg 闁绘粠鍨伴懜鎵磽閹惧啿鏆遍柨娑樻耿OG_ERR / LOG_WARN / LOG_NOTICE闁挎稑顧€缁辨繈鎮?klog 婵?100ms
//   闁归潧缍婇崳娲礆瀹勬澘鐓傚☉鎾村絻瑜版盯鏁嶅☉姘殢闁规挳鏀遍埀顑胯兌缁?syslog(103) 閻犲洩顕цぐ鍥Υ閸屾稓澹愮€殿喖绻掔划鐑樼▔閳ь剚绋夐悮瀵哥獥
//     [err:<TAG>] <msg>

use crate::dmesg;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
/// 闂傚棗妫旈懙鎴犫偓瑙勭煯缁犵喖鎯冮崟顐㈡暥闁哄秵鎮傞弫濠勬嫚椤栨粎鍨抽柕鍡楀€归弻濠冩櫠閻愬瓨顦ч煫鍥ф嚇閵嗗繘宕ョ仦缁㈠妱 tag_of()闁?
pub enum Code {
    ClkTscCalib,
    /// 闁哄啫鐖奸幐鎾绘晬濮濆硥C 闁哄秮鈧啿娅欏鎯扮簿鐟欙箓鏁嶉崼鐔革骏 delta / 濡増鍨瑰鐓庮嚕閸屾氨鍩楅柨?
    /// 闁哄啫鐖奸幐鎾绘晬濮橆厽鎷遍柛?APIC timer 濞戞挸绉磋ぐ鏌ユ偨椤帞绀勯柡宥佲偓鍐叉珯闁瑰瓨鐗為崳锔炬啑閸涱厹浜奸悹鎰╁劵缁?
    ClkApicTimer,
    /// 闁哄啫鐖奸幐鎾绘晬濞嗙櫃IC one-shot 濞戞挸绉磋ぐ鏌ユ偨閵婏附顦ч梻鍕Ф妤犲洭宕?PIT 闁搞儱鎼悾?tick
    ClkPitFallback,
    /// 闁哄啫鐖奸幐鎾绘晬濮橆剛鏆伴柡鍐硾濞呮帡宕?deadline 婵犙佸灩閸?/ 闂傚牏鍋炵涵鍫曞矗閸屾稒娈?
    ClkTimerInvalid,
    IrqIoapicMissing,
    /// 濞戞搩鍘介弻鍥晬濮濅竸DT 闁?IOAPIC 闁哄绱曞ú浼存晬鐏炵瓔妯嗛悹浣稿綖閼垫垿寮婵堢憹闁告瑯鍨甸惌楣冩偨閹插绀勫ǎ鍥ㄧ箖鐎垫梹娼娆惧殑闁?
    /// 濞戞搩鍘介弻鍥晬濞嗙硺APIC 闂佹彃绉撮悾楣冨触閹达絻鈧啰绱撻弽顐熸煠濠㈡儼绮剧憴?
    IrqIoapicRoute,
    /// 濞戞搩鍘介弻鍥晬?259 閻忕偛绻楅弬鈧鎯扮簿鐟?
    IrqPicMask,
    /// 濞戞搩鍘介弻鍥晬濞嗙硺APIC 鐎殿喗娲濋崜鐓庮啅閼奸娼堕柛妤冨Х閺?
    IrqPinBusy,
    /// SMP闁挎稒顑婸 濞戞挸锕﹂崵搴ｆ惥閸涱喗顦?
    SmpApTimeout,
    /// SMP闁挎稒鐭紙浼村椽鐏炴儳鐦归悗瑙勭煯缁ㄢ剝绋夊鍛憼闁革负鍔庡▓?CPU
    SmpAffinityCpu,
    /// SMP闁挎稒姘ㄩ崵搴ｇ矙鐎ｎ厾璁ｇ紒澶庮嚙閵囨垹鎷归妷顖滅闁烩晩鍠楅悥锝夋⒓閻斿嘲鐏欏☉鎾崇Т瑜版煡鎮介…鎺旂
    SmpMigrate,
    /// 缂佹崘娉曢埢濂告晬濮濇姬one 濠㈡儼绮剧憴?
    ThreadClone,
    /// 缂佹崘娉曢埢濂告晬濮濆硛S 闁告帒妫濋崢銈嗗緞鏉堫偉袝
    TlsAlloc,
    /// 閻庣懓顦崣蹇涙晬濞嗙爡U 濞戞挸绉甸弫顕€骞?SMEP
    SecSmepUnavail,
    /// 閻庣懓顦崣蹇涙晬濞嗙爡U 濞戞挸绉甸弫顕€骞?SMAP
    SecSmapUnavail,
    /// 閻庣懓顦崣蹇涙晬濞嗙爡U 濞戞挸绉甸弫顕€骞?NXE闁挎稑鐗撻妴澶嬬▔瀹ュ懎璁查柟绗涘棭鏀藉ù锝呯▌缁?
    SecNxUnavail,
    /// 閻庣懓顦崣蹇涙晬濮濈晝rotect 闁衡偓鐠哄搫鐓傞梻鍫㈠仦绾爼寮堕崘顔筋€欑紓浣稿閹?
    SecMprotectInvalid,
    /// 鐎殿喖鍊搁悥鍫曟晬?DE 闂傚嫨鍊濆ù?
    ExcDe,
    /// 鐎殿喖鍊搁悥鍫曟晬?NM 閻犱焦鍎抽ˇ顒佺▔瀹ュ懎璁查柣銏╃厜缁辨PU 闁诡垳澧楅埀顑嫪鍒掑璺虹Т缁辨挾鏁宀€鐔呯€垫澘瀚哥槐?
    ExcNm,
    /// 鐎殿喖鍊搁悥鍫曟晬?DB 閻犲鍟抽惁?
    ExcDb,
    /// 鐎殿喖鍊搁悥鍫曟晬?NMI 濞戞挸绉磋ぐ鑼沪韫囨碍鏉稿☉鎿冨幗閺?
    ExcNmi,
    /// 鐎殿喖鍊搁悥鍫曟晬?BP 闁哄偆鍘鹃崑?
    ExcBp,
    /// 鐎殿喖鍊搁悥鍫曟晬?OF 婵犙佸灩閸?
    ExcOf,
    /// 鐎殿喖鍊搁悥鍫曟晬?BR 閺夊牆婀遍弲顐ゆ惥婵犲嫭娅?
    ExcBr,
    /// 鐎殿喖鍊搁悥鍫曟晬?UD 闂傚牏鍋炵涵鍫曞箰閸ワ附濮?
    ExcUd,
    /// 鐎殿喖鍊搁悥鍫曟晬?DF 闁告瑥鐭傞崳鎼佸极閸涘瓨顔?
    ExcDf,
    /// 鐎殿喖鍊搁悥鍫曟晬?TS 闂傚牏鍋炵涵?TSS
    ExcTs,
    /// 鐎殿喖鍊搁悥鍫曟晬?NP 婵炲牆鍚€缁楀鈧稒锚濠€?
    ExcNp,
    /// 鐎殿喖鍊搁悥鍫曟晬?SS 闁哄秴鐗婇宀勬煥濞嗘帩鍤?
    ExcSs,
    ExcGp,
    /// 鐎殿喖鍊搁悥鍫曟晬?GP 闂侇偅姘ㄩ弫銈嗙┍濠靛洤袘闁挎稑鐗嗛幆?ring-3 闂傚牏鍋炵涵鍓佹媼閸ф锛栭柨?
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
/// 闂傚嫬绉舵鍥╂崉椤栨氨绐為柨娑欐皑妤犲洭宕?LOG_WARN闁挎稑鐭侀銏＄▕婢跺牃鍋撶仦鑺ョ闂侇偀鍋撻柛娆樺灣閺併倝濡村鍐ｅ亾?
    emit(dmesg::LOG_WARN, code, msg);
}

pub fn warn(code: Code, msg: &str) {
/// 闂傚牏鍋犻崵褔宕ㄩ崐鐕佸妳闁告稑顭槐鎵棯瑜嶉崺?LOG_NOTICE闁?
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
    // dmesg ring闁挎稑婢儁slog 103 闁告瑯鍨甸浼存晬? 濞戞挻褰冭ぐ娑㈠触鐏炵虎鍔勯柣鈺傛綑閸熸捇鏁嶅鑸垫櫓閻?闂傚嫬绉舵鍥ㄦ媴鎼搭煈鏆ラ柨娑樿嫰缁烩偓濡炪倛顕ч悿鍕籍?    // 闁告瑯鍨甸～鍡涙晬鐏炶偐鐟濆〒姘箚缁?tick 鐎殿喖鍊归?drain闁挎稑鐗嗙槐鎾舵暜?閺夆晜绋撻埢鑲╃磼閸噥鍓惧☉鎾筹梗缁楀懘寮崶顒€娅?tick 闁哄啳娉涚花顓熺▔瀹ュ懎璁查梻鍫㈠缁辨岸濡?
    crate::idt::serial_line(text);
}
