// src/subsystem/ipc/pty.rs 闂?pty master/slave pair over Port stream mode.
//
// 濠殿噯绲界换瀣煂?pty = 婵炴垶鎸堕崐鎾绘煂?Port stream闂佹寧绋戦悧鍡涘矗韫囨稑鐭楅悘鐐村灊缁憋綁鏌ㄥ☉姗嗘缂?
//   slave_rx: master 闂?闁哄鐗婇幐鎼佸矗? 闂?slave 闁?//   master_rx: slave 闂?闁哄鐗婇幐鎼佸吹? 闂?master 闁?//
// refs 闁荤姴娴傞崢铏圭不閻斿吋鏅柛顐ｇ矌閻?CapObject::PtyMaster / CapObject::PtySlave 婵炴垶鎸撮崑鎾斥槈閹绢垰浜鹃柣搴ｆ暩閹虫挾鑺遍弻銉︽櫖濠㈣埖绋撶粣?
//   master fd 闂佺懓鐏氶幐鍝ユ? 闂?slave_rx.send++闂侀潧妫斿▽鐒宻ter_rx.recv++
//   slave fd 闂佺懓鐏氶幐鍝ユ?  闂?slave_rx.recv++闂侀潧妫斿▽鐒宻ter_rx.send++
//   濠碘€冲级閸ㄦ繄绱為崨鏉戠倞闁绘劕鐡ㄩ弳?= master_refs==0 && slave_refs==0闂佹寧绋戦悧鍛偖鏉堛劎鈻?port 闂佺鍐╂悙婵?refs 閻熸粎澧楃敮鈥趁归崒鐐寸厒濠电姴鍟弶褰掓煥?//
// EOF / EPIPE 闁荤姴娴傞崢铏圭不閻斿吋鍋?port_stream 婵烇絽娲︾换鍡涙儊婢舵劖鏅?//   master 闁荤姴娲ｇ槐顔炬閻фΒ(0) = slave 闂佺绻堥崝鎴﹀磿閹绢喖绀傞柟鎯板Г閿涙棃鏌ㄥ☉妯荤OF闂?//   master 闂佸憡鍔栭悷杈╂閻уr(EPIPE) = slave 闂佺绻堥崝鎴﹀磿閹绢喖绀傞柟鎯板Г閿?
//   slave 闁荤姴娲ｇ槐顔炬閻фΒ(0) = master 闂佺绻堥崝鎴﹀磿閹绢喖绀傞柟鎯板Г閿涙棃鏌ㄥ☉妯荤OF闂?//   slave 闂佸憡鍔栭悷杈╂閻уr(EPIPE) = master 闂佺绻堥崝鎴﹀磿閹绢喖绀傞柟鎯板Г閿?

use crate::ipc_port;
use crate::sync::SpinLock;
use crate::syscall::EAGAIN;

pub const PTY_INIT_CAP: usize = 16;
/// pty 闁荤偞绋忛崝宀勫垂閸偅鍙忛悗锝庝憾閸熷洭姊洪幓鎺楃崪缂佽鲸鐟╁Λ鍐倷閹殿喚鎲梻鍌氬閸斞呮濮樿埖鏅慨妯煎仺閳ь剙鍟村鎹愮疀閹惧磭鈧姊洪弶璺ㄐ㈠┑顔规櫊楠炩偓濞达絽澹婇弶濠氭⒒閳ь剟宕犻敍鍕槷婵炲濮撮幊搴ゃ亹閸儱绀冮柛娑卞幘閹界娀姊婚崟顒€濮囬柛鈺傤殜婵?

// ---------------------------------------------------------------------------
// termios 闂佺粯顭堥崺鏍焵椤戣法绛忕紒杈ㄧ懇瀹曟﹢宕ㄩ鎯ь棎闂佸憡鐟禍婊勭濞戞埃鍋撳☉娅亪宕戝澶嬫櫖婵炴垶绮犻弨浠嬫偡濞嗗繐顏柍璇层偢楠炲秷顦舵い銏″灴瀹曠兘濡歌閺嗗繘鏌熼幘顔芥暠闁?libtty闂佹寧绋戦ˇ顓㈠焵?// 闁汇埄鍨伴崯顐︽儑椤掍胶鈻?forma-libc 闂?termios 闁诲海鎳撻懟顖炲矗韫囨稑瑙﹂悘鐐插⒔閳ь剦鍨堕弫?0 闁诲孩绋掗〃澶嬩繆椤撱垺鏅?闁煎顢?2 + line + cc[32] + 2闁煎顢?2闂?// 闁诲酣娼х紞濠勭礊?4闂佹寧绋戦¨鈧紒杈ㄧ箞瀹曟鎮℃惔顔兼櫍闁?tcgetattr/tcsetattr 闂佸憡鐟崹鍐裁洪崸妤€绠?memcpy闂佹寧绋戦惌鍌毭归崒鐐插強闁绘灏欏▓鎼佹煏?// ---------------------------------------------------------------------------

pub const NCCS: usize = 32;
pub const VINTR: usize = 0; // ^C
pub const VQUIT: usize = 1; // ^\
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4; // ^D
pub const VTIME: usize = 5;
pub const VMIN: usize = 6;
pub const VSUSP: usize = 10; // ^Z

pub const ISIG: u32 = 0x0001;
pub const ICANON: u32 = 0x0002;
pub const ECHO: u32 = 0x0008;
pub const ECHOE: u32 = 0x0010;
pub const ECHOK: u32 = 0x0020;
pub const ECHONL: u32 = 0x0040;
pub const NOFLSH: u32 = 0x0080;
pub const TOSTOP: u32 = 0x0100;
pub const ECHOCTL: u32 = 0x0200;
pub const IEXTEN: u32 = 0x8000;
pub const OPOST: u32 = 0x0001;
pub const ONLCR: u32 = 0x0004;
pub const OCRNL: u32 = 0x0008;
pub const ONOCR: u32 = 0x0010;
pub const ONLRET: u32 = 0x0020;
pub const ICRNL: u32 = 0x0100;
pub const IXON: u32 = 0x0400;
pub const IUTF8: u32 = 0x4000;
pub const CS8: u32 = 0x0300;
pub const CREAD: u32 = 0x0080;
pub const CLOCAL: u32 = 0x0800;

const IFLAG_OK: u32 = ICRNL | IXON | IUTF8;
/// 闂佸憡鑹鹃悧濠勬兜?flag 闂佽皫鍡橆棄闁诡喗娲熷畷锟犲即椤忓棛鐛ユ繛瀵稿Т閹冲繒鏁幘顔肩煑婵°倓鐒﹂幏閬嶆煕閹邦剚鍣洪柣妤€纾埀顒€婀遍崑鐔肩嵁閸ヮ剚鍎嶉柛鏇ㄤ簽缁夋挳鏌ㄥ☉妯绘拱婵犫偓椤撱垺鍎楅柕澶堝€楃粔鏉戔槈閹绢垰浜鹃悗鍨緲椤戝棛绮╂繝姘挅閻犱礁婀辩粈鍕箹?.3 闂佸搫绋勭换婵嬫偘濞嗘挻鏅璺虹墐閸?
const OFLAG_OK: u32 = OPOST | ONLCR | OCRNL | ONOCR | ONLRET;
const CFLAG_OK: u32 = CS8 | CREAD | CLOCAL;
const LFLAG_OK: u32 = ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHONL | NOFLSH | TOSTOP
    | ECHOCTL | IEXTEN;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Termios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; NCCS],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

impl Termios {
    pub const fn default_console() -> Self {
    /// 闂佺鐭囬崘銊у幀闂佸憡鐟ら崡宕囧垝椤栨粍濯奸柕鍫濈箳缁愭anonical + 闂佹悶鍎抽崑鐐参?+ 婵烇絽娲犻埀顒€鍟挎繛鍥倵濞戞瑯娈樻い鎴滅窔閺佸秴鈽夊鍛倳闂?\n闂佹剚鍋呮俊鐨塡n闂?
        Termios {
            c_iflag: 0,
            c_oflag: OPOST | ONLCR,
            c_cflag: 0,
            c_lflag: ISIG | ICANON | ECHO,
            c_line: 0,
            c_cc: [
                0x03, 0x1c, 0x7f, 0x15, 0x04, 0, 1, 0, 0x11, 0x13, 0x1a, 0, 0x12, 0x0f, 0x17, 0x16,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            c_ispeed: 0,
            c_ospeed: 0,
        }
    }

    /// 过滤非法 flag（未知位清零）；控制字符值接受任意字节。
    pub fn sanitize(&mut self) {
        self.c_iflag &= IFLAG_OK;
        self.c_oflag &= OFLAG_OK;
        self.c_cflag &= CFLAG_OK;
        self.c_lflag &= LFLAG_OK;
    }
}

pub type Winsize = [u16; 4];
/// winsize闂佹寧绋戝﹢顣弉ux 闁汇埄鍨伴崯顐︽儑椤掑嫭鏅慨婵堫攪w/col/xpixel/ypixel闂? 闁诲孩绋掗〃澶嬩繆椤撱垺鏅璺虹墐閸?

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PtyError {
    BadIndex,
    WouldBlock,
    BrokenPipe,
    Locked,
    // slave open 闂佸搫鍟抽崺鏍綍婵炶揪绲界粔宕囩箔閸岀偞鐓ュ〒姘功缁€鍑綢OCSPTLCK闂佹寧绋戦惁鍧ockpt 闂佸憡鎸哥粔鐢碘偓姘缁辨帒鈹戦幘鍓侇槴闂?
}

fn read_error(errno: i32) -> PtyError {
    match errno {
        EAGAIN => PtyError::WouldBlock,
        _ => PtyError::BadIndex,
    }
}
fn write_error(errno: i32) -> PtyError {
    match errno {
        EAGAIN => PtyError::WouldBlock,
        crate::syscall::EPIPE => PtyError::BrokenPipe,
        _ => PtyError::BadIndex,
    }
}

#[derive(Clone, Copy)]
pub struct PtyEntry {
    pub used: bool,
    pub slave_rx: u32,   // port id: master 写 → slave 读
    pub master_rx: u32,  // port id: slave 写 → master 读
    pub owner: u32,      // 分配者 pid（P1 槽位 0 防双 tty）
    pub locked: bool,    // TIOCSPTLCK：slave open 需解锁
    pub master_refs: u32,
    pub slave_refs: u32,
    pub gen: u32,        // 槽位世代号（防 ABA）
    pub termios: Termios, // 内核权威状态（TCGETS/TCSETS 直读写）
    pub winsize: Winsize, // TIOCGWINSZ/TIOCSWINSZ
    pub fg_pid: u32,      // 前台 pid：slave 打开者（login→exec sh 后 pid 不变）
}
const EMPTY: PtyEntry = PtyEntry {
    used: false,
    slave_rx: 0,
    master_rx: 0,
    owner: 0,
    locked: false,
    master_refs: 0,
    slave_refs: 0,
    gen: 0,
    termios: Termios::default_console(),
    winsize: [25, 80, 0, 0],
    fg_pid: 0,
};

static PTYS: SpinLock<alloc::vec::Vec<PtyEntry>> = SpinLock::new(alloc::vec::Vec::new());
/// 闂佺绻堥崝宀勬儑?pty 闁荤偞渚楅悡澶屾娴兼潙绀夐柕濠忚吂閸嬫挻鎷呯粙璺ㄢ偓濠氭⒑閺夎法鈻岀紒杈ㄧ懄缁嬪顓奸崨顓熸珒闂佹悶鍎遍幖顐︽偩?16 濠德ゅ蔼婵倝寮抽悢铏圭＜闁告洖澧庣粈鍡涙煏?/// 濠碘€冲级閸ㄦ繄绱?0 婵烇絽娲︾换鍕汲閳ь剛绱?tty 闂佺鐭囬崘銊у幀闂佸憡鐟ユ惔婊呮濞嗘挸鐭?tty 闂傚倸鍟ぐ鍐箟濠婂牊鏅鑸电〒楠炪垽鏌￠崪浣告珝闁?pty 闁荤姴鎼悿鍥╂崲閸愩剮?0闂佹寧绋戞總鏃傚垝?1 闁?/// 婵犮垼娉涚粔鍫曞极閵堝洨鐭氭繛宸簼閿涙繃淇婇懠璺盒撻柛銊ｅ姂瀹曟繈濡搁敂鐟颁壕濞达絿鎳撻埛鏍倵閻熸壆鐣柍褜鍓欓崐浠嬪Υ閸愵喗鈷愰柛顭戝枛椤?= 闂佸搫娲﹂崕鎶藉垂鎼淬劍鐓€鐎广儱鎳庨悡鍌炴煟閵娿儱顏繛鎾瑰煐瀵板嫯顦撮柛灞诲妼椤?+ 1闂佹寧绋戦悧鍡涘箚閸垻鐭氶柣鎴烆焺椤愶附鏅?/// 缂備礁鐬奸崕銈堟綍婵炴垶鎸哥粔瀵告暜閸モ晝纾介柍鍝勵儑缁€澶嬩繆閸欏鐏婄紓宥呮嚇瀹?婵炴垶鎸婚悧鏃堝船椤掑嫬鐭楃€瑰嫮澧楅煬顒€顪冮悷鏉胯埞濠殿喒鏅犻幃浠嬫偄闁垮娈ラ梺鍛婄◤閸斿秴锕㈤敓鐘茬闁告侗鍤伴弮鍌楀亾鐟欏嫮鍟茬紒杈ㄧ箞濮?ABA闂佹寧绋戦ˇ顓㈠焵?

pub fn init() {
}
    // 闂佽鍨虫晶妤呭焵椤戭剙鍟悗濠氭⒑閺夎法鈻岀紒杈╁閿涘啴寮介…鎴濅还 pty_alloc 闂佸搫鍟冲▔娑氱磽閹捐埖鍋樻い顓熷笧缁€鍕煕閹邦剚鍣洪柣妤佸▕瀹曞ジ宕卞Δ鈧崵鎺楁倶韫囨矮鍚柛妤€閰ｉ弫宥嗗緞閸艾浜?

fn make_stream() -> Result<u32, &'static str> {
    let id = ipc_port::port_create_with_class(ipc_port::RtClass::Control).ok_or("pty: oom")?;
    if ipc_port::port_setopt(id, ipc_port::PORT_OPT_STREAM).is_err() {
        ipc_port::port_close_recv(id);
        ipc_port::port_close_send(id);
        return Err("pty: stream init failed");
    }
    Ok(id)
}

fn init_slot(e: &mut PtyEntry, idx: usize, owner: u32) -> Result<usize, &'static str> {
/// 闂侀潻璐熼崝宀勫礄閿涘嫭鍏滄い鏃囧吹缁犵晫绱掔仦鐐仢婵☆偂绮欓幆鍐礋椤戭偒鍋呴幏?e 婵炴垶鎸搁敃銈夊垂閸偅鍙忛悗锝庝簻椤曆冣槈閹绢垰浜炬繛?pty闂佹寧绋戦悧鍡涘垂閸楃儐鍤堥柛婵嗗閽?port + 婵犻潧顦介崑鍛焽椤栫偞鍎庢い鏇炴缁€鍡涙煏?
    let slave_rx = make_stream()?;
    let master_rx = match make_stream() {
        Ok(id) => id,
        Err(e) => {
            ipc_port::port_close_recv(slave_rx);
            ipc_port::port_close_send(slave_rx);
            return Err(e);
        }
    };
    ipc_port::port_close_recv(slave_rx);
    ipc_port::port_close_send(master_rx);
    *e = PtyEntry {
        used: true,
        slave_rx,
        master_rx,
        owner,
        locked: true, // 婵帗绋掗…鍫ヮ敇缂佹鈻斿┑鐘叉处閺佹岸鏌ㄥ☉姗嗗妽OSIX unlockpt 濠电偟绻濋懗鍫曞煝閼测晜鍠嗛柨婵嗩槹閺?
        master_refs: 1,
        slave_refs: 0,
        gen: e.gen.wrapping_add(1),
        termios: Termios::default_console(),
        winsize: [25, 80, 0, 0],
        fg_pid: 0,
    };
    Ok(idx)
}

/// 闂佸憡甯掑Λ婵嬪储閵堝棛鈻旈柍褜鍓氱粙?pty闂侀潧妫旈幈绌塻ter 缂備焦妫忛崹鎵閳哄懏鍋ㄩ柕濞у嫭娈搁柣鐘差儏閸熶即寮妶澶婃闁谎冩憸缁€鍓唝s_pty_alloc闂佹寧绋戦ˇ鎵偓鍨瀵灚寰勯崼姘壕?/// `console` 闁荤姴娴傞崢铏圭不閻斿吋鏅慨婵堫殦y 闂佺鐭囬崘銊у幀闂佸憡鐟︽竟鍡欌偓姘煎弮瀹曪繝鎮╅幍娆惧亝閹?0闂佹寧绋戦悧鍡楊嚕?tty 闂傚倸鍟ぐ鍐箟濠婂牊鏅慨姗嗗帨椤愶絾濯?0 閻庣懓鎲¤ぐ鍐ㄧ暦娴煎瓨鍋?闂?Err闂佹寧绋戦¨鈧紒?
/// 闂佸搫鎷嬮崳锝夊焵椤掍浇澹橀柛銊ラ叄閺屽﹤顓艰箛鏇狀槱ptystress / 闂佸搫鐗滄禍婵嗩焽閸偅鍎熼柡鍐ㄥ€归弳蹇涙煥濞戞﹩妲奸柣鎴檮濞煎宕堕妸鎰靛亝閹?0闂佹寧绋戦懟顖炈囬弻銉﹀仺闁靛ě鈧弫鍕⒒閸屾艾绾ч摝搴ㄦ煙鐎涙澧┑顔规櫊楠炩偓濞达絿鎳撻埛鏍倵閻熸壆鐣柍?/// 闂佸憡甯楃粙鎴犵磽閹捐绫嶉柡鍫滅祷閳峰牆鈽?port 闂?send/recv 闂?1 婵?ref闂?///   slave_rx: send=1闂佹寧绋戝鐧畇ter 闂佸憡鍔栭悷褔顢旈鍕櫖濠㈣泛顦辩粻浠嬫煟閿濆棛鎳曠紒杈╂箷ecv=1闂佹寧绋戝鍍盿ve 闁荤姴娲╁畷鐢割敂椤掑嫭鏅鑸靛姇濞呯偤鏌￠埀顒勫礈瑜忛幖?slave open
///   master_rx: recv=1闂佹寧绋戝鐧畇ter 闁荤姴娲╁畷鐢割敂椤掑嫭鏅璺侯槺缁犱粙鏌ｉ敐鍡欐嚂缂佽京婀梕nd=1闂佹寧绋戝鍍盿ve 闂佸憡鍔栭悷褔顢旈鍕櫖濠㈣埖鍔曞▍鐐烘煛閳ь剟宕滆閹?slave open
pub fn pty_alloc(owner: u32, console: bool) -> Result<usize, &'static str> {
    let mut g = PTYS.lock();
    if console {
        if g.is_empty() {
            if g.try_reserve(1).is_err() {
                return Err("pty: oom");
            }
            g.push(EMPTY);
        }
        if g[0].used {
            return Err("pty: slot 0 busy");
        }
        return init_slot(&mut g[0], 0, owner);
    }
    for i in 1..g.len() {
    // 闂佸搫鎷嬮崳锝夊焵椤掍浇澹橀柛銊ラ叄閺屽﹤顓艰箛鏇犵崶婵犮垼娉涚粔鍫曞极閵堝洨鐭氭繛宸簼閿涙繃淇婇崣澶嬬伄缂?..len闂佹寧绋戦¨鈧紒杈ㄧ箞瀹曘儵鏁冮埀顒勫垂椤栫偛绀夐柕濠忚吂閸嬫挻鎷呴悷鎵虫寘闁诲海鎳撶粻宥夊焵?
        if !g[i].used {
            return init_slot(&mut g[i], i, owner);
        }
    }
    if g.try_reserve(1).is_err() {
        return Err("pty: oom");
    }
    g.push(EMPTY);
    let idx = g.len() - 1;
    init_slot(&mut g[idx], idx, owner)
}

pub fn pty_abort(idx: usize) {
/// 闂佸憡甯掑Λ婵嬪储閵堝棗绶為弶鍫亯琚濋梺鎼炲劤閸嬬偟鍒掗幘顔芥櫖闁秆屾櫍ster fd 闂佸搫鍟版慨鐢垫兜鐠轰警鍤堥柧蹇撴贡瑜板矂鏌￠崘顓у晣缂佽鲸宀告俊?
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            ipc_port::port_close_send(e.slave_rx);
            ipc_port::port_close_recv(e.slave_rx);
            ipc_port::port_close_send(e.master_rx);
            ipc_port::port_close_recv(e.master_rx);
            e.used = false;
        }
    }
}

pub fn pty_master_addref(idx: usize) {
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            e.master_refs += 1;
            ipc_port::port_send_addref(e.slave_rx);
            ipc_port::port_recv_addref(e.master_rx);
        }
    }
}

pub fn pty_slave_addref(idx: usize) {
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            e.slave_refs += 1;
            ipc_port::port_recv_addref(e.slave_rx);
            ipc_port::port_send_addref(e.master_rx);
        }
    }
}

pub fn pty_close_master(idx: usize) {
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if !e.used {
            return;
        }
        e.master_refs = e.master_refs.saturating_sub(1);
        ipc_port::port_close_send(e.slave_rx);
        ipc_port::port_close_recv(e.master_rx);
        if e.master_refs == 0 && e.slave_refs == 0 {
            e.used = false; // 婵炴垶鎸堕崐鎾绘煂?port 閻庣懓鎲¤ぐ鍐?refs 閻熸粎澧楃敮鈥趁归崒鐐寸厒濠电姴鍟弶?
        }
    }
}

pub fn pty_close_slave(idx: usize) {
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if !e.used {
            return;
        }
        e.slave_refs = e.slave_refs.saturating_sub(1);
        ipc_port::port_close_recv(e.slave_rx);
        ipc_port::port_close_send(e.master_rx);
        if e.master_refs == 0 && e.slave_refs == 0 {
            e.used = false;
        }
    }
}

pub fn pty_master_refs(idx: usize) -> u32 {
    PTYS.lock().get(idx).map(|e| e.master_refs).unwrap_or(0)
}
pub fn pty_slave_refs(idx: usize) -> u32 {
    PTYS.lock().get(idx).map(|e| e.slave_refs).unwrap_or(0)
}

pub fn pty_read_master(idx: usize, buf: &mut [u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.master_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    ipc_port::port_stream_read(pid, buf).map_err(read_error)
}
pub fn pty_write_master(idx: usize, data: &[u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.slave_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    ipc_port::port_stream_write(pid, data).map_err(write_error)
}
pub fn pty_read_slave(idx: usize, buf: &mut [u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.slave_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    ipc_port::port_stream_read(pid, buf).map_err(read_error)
}
pub fn pty_write_slave(idx: usize, data: &[u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.master_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    ipc_port::port_stream_write(pid, data).map_err(write_error)
}

// --- TIOCSPTLCK / TIOCGPTN 闂佽　鍋撴い鏍ㄧ⊕鐎?---

pub fn pty_locked(idx: usize) -> bool {
/// 闁哄鏅滈弻銊ッ洪弽顬綁骞嬮幒鏃傂㈤梺鍝勫閸ㄤ即骞嗘担鐟扮窞闁告洦浜為懝?locked闂佹寧绋戝﹢绀桹CSPTLCK 闂佸搫琚崕鎾敋濡ゅ懏鍋ㄦい顓熷笧缁€鍡涙煏?
    PTYS.lock().get(idx).map(|e| e.used && e.locked).unwrap_or(false)
}

pub fn pty_unlock(idx: usize) -> bool {
/// 闁荤喐鐟辩紞渚€寮ㄩ敐澶嬫櫖闁秆呯亹lockpt闂佹寧绋戦ˇ顓㈠焵椤掆偓閸婇鍒掓惔銊ョ濞达絿鐡旈崯鍛存煙?master 缂備焦妫忛崹鍐测枔閹寸姵瀚柛鎰典簼閺嗗繘鏌ら弶鎸庡珔缂佽鲸鐟╁畷姗€宕ㄩ鎯ь棎婵炴挻鐨滈崘銊ユ闂佸搫绋勭换婵嬫偘?fd闂佹寧绋戦ˇ顓㈠焵?
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.locked = false;
            true
        }
        _ => false,
    }
}

pub fn pty_relock(idx: usize) -> bool {
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.locked = true;
            true
        }
        _ => false,
    }
}

/// 闂佺懓鐏氶幐鍝ユ?slave 缂備焦妫忛崹鐣屾濮楃攪SIX 闂佺绻掗崢褔顢欓幇顔绘勃闁稿本绮庨惀?SYS_PTY_OPEN_SLAVE 闁荤姴顑呴崯浼村极閵堝鏅繛鎴灻弫鍫曟煛?VFS 闂?/// /dev 濠殿喗甯掗崐鍛婃償閻戣姤鏅璺虹墐閸嬫挻绌辩粊鍢絢ed 闂佸搫鍟抽崺鏍偓姘缁辨帒鈹戦幘鍓侇槱闁荤姴顑呴崯浼村极閵堝妫橀悷娆忓琛奸柣?EACCES闂佹寧绋戦¨鈧紒杈含閹肩偓绻濋崟顒佺彧/缂備礁鐬奸崕銈堟綍 闂?BadIndex
/// 严格解析 "/dev/pts/N"（纯十进制、无多余路径段）。路径穿越防护。
pub fn pty_parse_pts(path: &str) -> Option<usize> {
    let rest = path.strip_prefix("/dev/pts/")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

pub fn pty_slave_open(idx: usize, pid: u32) -> Result<(), PtyError> {
/// 闂佹寧绋戦悧鎰版儍閻斿吋鍋ㄩ柕濠忛檮閻撴瑩鏌￠崟顓炐㈤柣?ENOENT闂佹寧绋戦ˇ顓㈠焵椤戣法绠筽id` 闁荤姳鐒﹀妯肩礊瀹ュ棛鈻旈柛婵嗗椤ゅ懘鏌?pid闂佹寧绋戦悧鍛┍婵犲洤鐭楃€瑰嫭澹嗛幗鐔虹磼?kill 闂佺儵鏅╅崰妤呮偉閿濆鏅?/// login exec sh 闂?pid 婵炴垶鎸哥粔纾嬨亹婢舵劖鏅璺虹墐閸?
    let mut g = PTYS.lock();
    let e = g.get_mut(idx).ok_or(PtyError::BadIndex)?;
    if !e.used {
        return Err(PtyError::BadIndex);
    }
    if e.locked {
        return Err(PtyError::Locked);
    }
    e.slave_refs += 1;
    e.fg_pid = pid;
    ipc_port::port_recv_addref(e.slave_rx);
    ipc_port::port_send_addref(e.master_rx);
    Ok(())
}

// --- termios / winsize / 闂佸憡鎸哥粔纾嬨亹?pid 闁荤姳绀佸鈥澄涢崼鏇熸櫖闁秆勬▓ctl 闂佽　鍋撴い鏍ㄧ⊕鐎氬ジ鏌?---

pub fn pty_get_termios(idx: usize) -> Option<Termios> {
    PTYS.lock().get(idx).map(|e| if e.used { e.termios } else { Termios::default_console() })
}

pub fn pty_set_termios(idx: usize, t: &Termios) -> bool {
/// 闁荤姳绀佹晶浠嬫偪?termios闂佹寧绋戦悧鍡涘储?sanitize 闂傚倸鐗忛崑鐐垫兜閼稿灚濯寸€广儱绻掔粈鍡涙煏閸℃鈧鍒?master/slave fd 闂佸綊鏅查悞锕€锕㈡笟鈧顔炬崉閸濆嫯顔夐柣鐘差儏閸犳稓妲愬▎鎾崇闁告侗鍠氭竟瀣€掑鈧崘銊ユ闂佸搫绋勭换婵嬫偘濞嗘挻鏅璺虹墐閸?
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.termios = *t;
            e.termios.sanitize();
            true
        }
        _ => false,
    }
}

pub fn pty_get_winsize(idx: usize) -> Option<Winsize> {
    PTYS.lock().get(idx).map(|e| if e.used { e.winsize } else { [0; 4] })
}

pub fn pty_set_winsize(idx: usize, ws: &Winsize) -> bool {
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.winsize = *ws;
            true
        }
        _ => false,
    }
}

pub fn pty_owner_is(idx: usize, pid: u32) -> bool {
/// 闂佸憡甯囬崐鏍蓟?pid 闂佸搫瀚烽崹浼村箚娴ｅ湱鈻?pty 濠德ゅ皺閺咁偄鈻?master 闂佸綊鏅查悞锕€锕㈡笟鈧幊鎾诲椽閸愵亞顦﹖ty 闁哄鏅滅粙鎾诲煝婵傚摜鍙曟い鎰ㄢ偓铏殔闂佹寧绋戦惉濂稿极閵堝棛顩查幖杈剧悼閻帞绱掗弮鎴濈仧濞ｅ洤锕畷锝夋偪椤栨粍鍏遍梺绋跨箰缁嬪嫮妲愬璺何?
    PTYS.lock().get(idx).map(|e| e.used && e.owner == pid).unwrap_or(false)
}

pub fn pty_get_fg_pid(idx: usize) -> u32 {
    PTYS.lock().get(idx).map(|e| if e.used { e.fg_pid } else { 0 }).unwrap_or(0)
}

pub fn pty_set_fg_pid(idx: usize, pid: u32) {
/// 闁荤姳绀佹晶浠嬫偪?pty 闂佸憡鎸哥粔纾嬨亹鐎涙ɑ浜ゆ繛鎴炲焹閺屻倗绱撴担绋款伒缂佽鲸鐟﹂幏鍛煥閳ь剛绮悢鐓庣鐟滃秹宕哄Δ鍛櫖婵繄銇搒etpgrp 婵?TIOCGPGRP 闂佺绻楁禍顒勫极閵堝瑙﹂悘鐐跺亹椤忛亶鏌℃径鍫濆姕缂侇煈鍣ｉ弫宥嗗緞閸艾浜?
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            e.fg_pid = pid;
        }
    }
}

pub fn pty_query(out: &mut [u8]) -> usize {
/// 闂佸搫顑嗛惌顔戒繆閸ヮ灛锝夊箣閹烘梻孝闂佺粯顭堥崺鏍焵椤戣法绛忕紒杈ㄧ崺ty 閻庤娲嶉弲婊呰姳濠靛绠掗柕蹇曞濡插鎮楅棃娑氱Ш缂傚秴鐗嗘晥闁绘ɑ浜介埀顒€鍟撮弫宥嗗緞閸艾浜鹃柛灞剧〒濡层劍淇?20 闁诲孩绋掗〃澶嬩繆椤撱垺鏅?/// used u32, gen u32, owner u32, master_refs u32, slave_refs u32闂?/// buffer 婵炴垶鎸哥粔鐑藉礃婵犳艾绠ｆい蹇撴噺閻掍粙鏌ㄥ☉妯肩劮缂佺粯鍨垮畷鍫曟倷閹绘帗娅㈤梺绋跨箞閸庨亶鎮鸿閹崇偤宕掑☉娆愵啀闂?
    let g = PTYS.lock();
    let mut n = 0usize;
    for e in g.iter() {
        if n + 20 > out.len() {
            break;
        }
        for v in [
            e.used as u32,
            e.gen,
            e.owner,
            e.master_refs,
            e.slave_refs,
        ] {
            out[n..n + 4].copy_from_slice(&v.to_le_bytes());
            n += 4;
        }
    }
    n
}

pub fn pty_stats() -> (usize, usize, usize) {
/// 闁荤姴顑呴崯鎶芥儊椤栫偞鏅慨姗嗗帨椤愶絾濯寸€广儱娲ㄩ崺鐘绘偣?(used, master_refs, slave_refs)闂?
    let g = PTYS.lock();
    let mut used = 0usize;
    let mut m = 0usize;
    let mut s = 0usize;
    for e in g.iter() {
        if e.used {
            used += 1;
            m += e.master_refs as usize;
            s += e.slave_refs as usize;
        }
    }
    (used, m, s)
}

pub fn pty_slave_path(idx: usize, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    let prefix = b"/dev/pts/";
    let mut i = 0;
    while i < prefix.len() && n < out.len() {
        out[n] = prefix[i];
        n += 1;
        i += 1;
    }
    let mut v = idx;
    let mut digits = [0u8; 8];
    let mut dc = 0usize;
    if v == 0 {
        digits[0] = b'0';
        dc = 1;
    }
    while v > 0 {
        digits[dc] = b'0' + (v % 10) as u8;
        v /= 10;
        dc += 1;
    }
    while dc > 0 && n < out.len() {
        dc -= 1;
        out[n] = digits[dc];
        n += 1;
    }
    n
}

// --- poll 闂佽　鍋撴い鏍ㄧ⊕鐎?---

pub fn pty_slave_rx_port(idx: usize) -> u32 {
/// 濠碘€冲级閸ㄦ繄绱?slave_rx port id闂佹寧绋戝鍎乻_read 闂傚倸鍟抽褔銆侀敐鍥ㄥ珰缂備焦蓱閺嗗牓鏌?waiter 闂佹眹鍩勯悡澶屾濮樿泛违?
    PTYS.lock().get(idx).map(|e| if e.used { e.slave_rx } else { 0 }).unwrap_or(0)
}
pub fn pty_master_rx_port(idx: usize) -> u32 {
/// 濠碘€冲级閸ㄦ繄绱?master_rx port id闂?
    PTYS.lock().get(idx).map(|e| if e.used { e.master_rx } else { 0 }).unwrap_or(0)
}

pub fn pty_master_available(idx: usize) -> usize {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.master_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return 0;
    }
    ipc_port::port_stream_available(pid)
}
pub fn pty_slave_available(idx: usize) -> usize {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.slave_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return 0;
    }
    ipc_port::port_stream_available(pid)
}
