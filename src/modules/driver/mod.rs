//! 缂佺喍绔存す鍗炲З濡楀棙鐏﹂敍姘愁啎婢跺洤褰傞悳棰佺瑢閻㈢喎鎳￠崨銊︽埂閻ф槒顔囬妴?//!
//! 鏉╂瑦妲?DSM閿涘牐顔曟径鍥ㄦ箛閸旓紕顓搁悶鍡楁珤閿涘娈戦崘鍛壋娓氀勬殶閹诡喗绨妴鍌氬敶閺嶆悂鈹嶉崝銊ユ躬閸掓繂顫愰崠鏍ㄦ缂?//! [`driver_register`] 閻ф槒顔囬崚鏉垮弿鐏炩偓鐠佹儳顦悰顭掔幢閻劍鍩涢幀渚€鈹嶉崝銊︽箛閸斺槄绱橫4 鏉╀胶些閿涘绮?
//! `SYS_DSM_DRIVER_REGISTER` 濞夈劌鍞介崚鏉挎倱娑撯偓鐠佹儳顦悰顭掔礄`kernel=false`閿涘鈧颈SM 閺堝秴濮?
//! 缂?`sys_dsm_devlist` 閺嬫矮濡囩拋鎯ь槵鐞涱煉绱濋獮鎯扮枂鐠囶澀绨ㄦ禒鍫曟Е閸掓绱橫3閿涘鍔呴惌銉у劰閹绘帗瀚堟稉搴ｅЦ閹?//! 閸欐ê瀵查敍娑樼妇鐠哄磭鏁遍崘鍛壋鐠佹澘缍嶉敍瀛孲M 鏉烆喛顕楃搾鍛閸掋倕鐣鹃崓鍨劥閵?//!
//! 鐠佹儳顦崣鎴犲箛缂佺喍绔撮崷銊ュ敶閺嶉潻绱欑涵顑挎閺嬫矮濡囬棁鈧悧瑙勬綀閿涙瓍CI 闁板秶鐤嗙粚娲？ / ACPI / 鐠佹儳顦弽鎴礆閿?//! 閸愬懏鐗虫禒銉啎婢跺洩銆冭ぐ銏犵础閺嗘挳婀堕弸姘缂佹挻鐏夐妴渚? 鐠ч鏁ら幋閿嬧偓渚€鈹嶉崝銊ュ讲閸︺劏绻嶇悰灞炬濞夈劌鍞?濞夈劑鏀㈤敍?//! 鐠佹儳顦悰銊ф暠 [`SpinLock`] 娣囨繃濮㈤敍鍧唎ot 閺冣晜婀?BSP 妞ゅ搫绨▔銊ュ斀娑撳氦绻嶇悰灞炬楠炶泛褰傚▔銊ュ斀楠炶泛鐡ㄩ敍澶堚偓?
use alloc::vec::Vec;
use crate::sync::spinlock::SpinLock;

pub mod kbdchan;
pub mod uartchan;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
/// 设备类别（内核 ABI：sys_dsm_devlist 记录中的 u32 值）。
pub enum DeviceClass {
    /// 串口 console（boot / panic 日志，内核态极简路径）。
    Console = 0,
    /// PS/2 键盘。
    Keyboard = 1,
    /// 块设备（AHCI 根盘）。
    Block = 2,
    /// 显示（virtio_gpu）。
    Display = 3,
    /// 时钟源（PIT / RTC）。
    Timer = 4,
    /// 网络（预留）。
    Network = 5,
    /// 音频（预留）。
    Audio = 6,
    /// 终端（tty/pty，P5 管理）。
    Terminal = 7,
}

/// 驱动/设备生命周期状态（内核 ABI：记录中的 u32 值）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum DriverState {
    /// 已枚举（硬件发现，等待绑定）。
    Present = 0,
    /// 已绑定驱动。
    Bound = 1,
    /// 就绪（驱动完成初始化，可服务）。
    Ready = 2,
    /// 故障（心跳超时 / 异常）。
    Faulted = 3,
}

#[derive(Clone, Copy)]
/// 设备表记录（固定布局，与用户态 ABI 一致）。
/// `#[repr(C)]`：内核与 dsm 用户态按 name/class/state/kernel/active/slot 的声明顺序
/// 手工序列化，禁止 Rust 字段重排。
#[repr(C)]
pub struct DriverEntry {
    pub name: [u8; 24],
    /// NUL 缂佹挸鐔崥宥囆為敍鍫氬⒐23 鐎涙濡?+ 1 娑?NUL閿涘鈧?
    pub class: DeviceClass,
    pub state: DriverState,
    pub kernel: bool,
    /// true = 閸愬懏鐗抽幀渚€鈹嶉崝顭掔幢false = 閻劍鍩涢幀渚€鈹嶉崝銊︽箛閸斺槄绱橫4 鏉╀胶些閸氬骸鍤悳甯礆閵?
    pub active: bool,
    /// 濡叉垝缍呴張澶嬫櫏閿涘牆鍑￠惂鏄忣唶閿涘鈧郡evlist 鏉堟挸鍤崗銊╁劥濡叉垝缍呴敍灞剧Х鐠愮鈧懍浜掑銈堢儲鏉╁洨鈹栧Σ濮愨偓?
    pub slot: u32,
}

impl DriverEntry {
    pub const fn empty() -> Self {
        DriverEntry { name: [0; 24], class: DeviceClass::Console, state: DriverState::Present, kernel: true, active: false, slot: 0 }
    }
}

#[derive(Clone, Copy)]
/// 鐠佹儳顦禍瀣╂閿涘牆鍞撮弽?ABI閿涙瓪sys_dsm_events` 鐠佹澘缍嶉敍灞芥祼鐎?24 鐎涙濡敍澶堚偓?
#[repr(C)]
pub struct DevEvent {
    pub kind: u32,
    /// 0=Added(濞夈劌鍞? 1=Removed(濞夈劑鏀? 2=StateChanged 3=Faulted閵?
    pub slot: u32,
    /// 鐠佹儳顦悰銊π担宥冣偓?
    pub pid: u32,
    /// 閸忓疇浠堟潻娑氣柤 pid閿涘牆鍞撮弽鍛娾偓渚€鈹嶉崝銊よ礋 0閿涘鈧?
    pub ts: u64,
}

impl DevEvent {
    pub const fn empty() -> Self {
        DevEvent { kind: 0, slot: 0, pid: 0, ts: 0 }
    }
}

pub const EV_CAP: usize = 64;
/// 娴滃娆㈤梼鐔峰灙鐎瑰綊鍣洪妴?

#[derive(Clone, Copy)]
/// 鐠佹儳顦悰銊π担宥呭敶闁劎濮搁幀渚婄礄閸氼偄绺剧捄宕囩搼鏉╂劘顢戦幀浣哥摟濞堢绱濇稉宥囨纯閹恒儲姣氶棁鑼舶閻劍鍩涢幀渚婄礆閵?
struct Slot {
    pub entry: DriverEntry,
    pub active: bool,
    /// 濡叉垝缍呴張澶嬫櫏閿涘牆鍑￠惂鏄忣唶閿涘鈧?
    pub pid: u32,
    /// 濞夈劌鍞芥潻娑氣柤 pid閿涘牏鏁ら幋閿嬧偓渚€鈹嶉崝顭掔幢閸愬懏鐗抽幀浣疯礋 0閿涘鈧?
    pub hb_tick: u64,
}

impl Slot {
    const fn empty() -> Self {
        Slot { entry: DriverEntry::empty(), active: false, pid: 0, hb_tick: 0 }
    }
}

static TABLE: SpinLock<TableInner> = SpinLock::new(TableInner {
/// 閸忋劌鐪拋鎯ь槵鐞?+ 娴滃娆㈤梼鐔峰灙閵嗕繝oot 閺冣晜婀?BSP 妞ゅ搫绨▔銊ュ斀閸楄櫕瀵旈柨渚婄礄閺冪姷鐝垫禍澶涚礆閿?/// 鏉╂劘顢戦弮鍓佹暏閹撮攱鈧線鈹嶉崝銊︽暈閸?韫囧啳鐑?濞夈劑鏀㈤獮璺哄絺鏉╂稑鍙嗛敍宀€鏁遍柨浣疯鐞涘苯瀵查妴?
    slots: Vec::new(),
    count: 0,
    ev_head: 0,
    ev_tail: 0,
    events: [DevEvent::empty(); EV_CAP],
});

struct TableInner {
    slots: Vec<Slot>,
    /// 閸斻劍鈧浇顔曟径鍥€冮敍姘瘻闂団偓閹碘晛顔愰妴鍌浶担宥呭娇缁嬪啿鐣炬稉宥咁槻閻劉鈧柡鈧柨甯囩紓鈺€绱版担鎸庡瘮閺堝鈧?slot 濠曞倻些閵?
    count: usize,
    ev_head: usize,
    ev_tail: usize,
    events: [DevEvent; EV_CAP],
}

fn boot_ticks() -> u64 {
    crate::time::ticks_since_boot_start()
}

fn enqueue_locked(t: &mut TableInner, kind: u32, slot: u32, pid: u32) {
/// 閸氭垳绨ㄦ禒鍫曟Е閸掓鎷烽崝鐘辩閺夆€茬皑娴犺绱欓柨浣稿敶鐠嬪啰鏁ら敍澶堚偓?
    let next = (t.ev_tail + 1) % EV_CAP;
    if next == t.ev_head {
        t.ev_head = (t.ev_head + 1) % EV_CAP;
        // 闂冪喎鍨鈽呯窗娑撱垹绱旈張鈧弮褌绔撮弶掳鈧?
    }
    t.events[t.ev_tail] = DevEvent { kind, slot, pid, ts: boot_ticks() };
    t.ev_tail = next;
}

/// 閻ф槒顔囨稉鈧稉顏勫敶閺嶅憡鈧線鈹嶉崝銊ｂ偓淇檔ame` 娴兼俺顫﹂幋顏呮焽閸?23 鐎涙濡妴鍌濈箲閸ョ偞蝎娴ｅ稄绱欐径杈Е鏉╂柨娲?
pub fn driver_register(name: &[u8], class: DeviceClass) -> usize {
/// `usize::MAX`閿涘鈧倿鈧艾鐖堕崷?boot 閺冣晜婀￠崚婵嗩潗閸栨牞鐭惧鍕殶閻㈩煉绱濇稊鐔峰讲閸︺劏绻嶇悰灞炬鐠嬪啰鏁ら妴?/// 濡叉垝缍?= 缁楊兛绔存稉顏嗏敄闂傚弶蝎閿涘牊妞跨捄鍐┬稉宥呭竾缂傗斂鈧椒绗夌粔璇插З閿涘奔绻氶幐浣剐担宥呭娇缁嬪啿鐣鹃敍澶堚偓?
    let mut t = TABLE.lock();
    let slot = match (0..t.slots.len()).find(|&i| !t.slots[i].active) {
        Some(i) => i,
        None => {
            t.slots.push(Slot::empty());
            t.slots.len() - 1
        }
    };
    let s = &mut t.slots[slot];
    let n = name.len().min(23);
    s.entry.name[..n].copy_from_slice(&name[..n]);
    s.entry.class = class;
    s.entry.state = DriverState::Present;
    s.entry.kernel = true;
    s.entry.active = true;
    s.entry.slot = slot as u32;
    s.active = true;
    s.pid = 0;
    s.hb_tick = boot_ticks();
    t.count += 1;
    enqueue_locked(&mut t, 0, slot as u32, 0);
    slot
}

pub fn driver_register_user(name: &[u8], class: u32) -> i32 {
/// 閻劍鍩涢幀渚€鈹嶉崝銊︽暈閸愬矉绱檚yscall 352閿涘鈧繖name` 閹搭亝鏌囬崚?23 鐎涙濡敍瀹峜lass` 閻╁瓨甯撮柅蹇庣炊閵?/// 鏉╂柨娲栧Σ鎴掔秴閿涘潟32閿涘苯銇戠拹銉ㄧ箲閸ョ偠绀?errno閿涘鈧倹蝎娴?= 缁楊兛绔存稉顏嗏敄闂傚弶蝎閿涘瞼菙鐎规矮绗夋径宥囨暏濠曞倻些閵?
    let class = match class {
        0 => DeviceClass::Console,
        1 => DeviceClass::Keyboard,
        2 => DeviceClass::Block,
        3 => DeviceClass::Display,
        4 => DeviceClass::Timer,
        5 => DeviceClass::Network,
        6 => DeviceClass::Audio,
        7 => DeviceClass::Terminal,
        _ => return crate::syscall::EINVAL,
    };
    let pid = crate::sched::current_pid();
    let mut t = TABLE.lock();
    let slot = match (0..t.slots.len()).find(|&i| !t.slots[i].active) {
        Some(i) => i,
        None => {
            t.slots.push(Slot::empty());
            t.slots.len() - 1
        }
    };
    let s = &mut t.slots[slot];
    let n = name.len().min(23);
    s.entry.name[..n].copy_from_slice(&name[..n]);
    s.entry.class = class;
    s.entry.state = DriverState::Present;
    s.entry.kernel = false;
    s.entry.active = true;
    s.entry.slot = slot as u32;
    s.active = true;
    s.pid = pid;
    s.hb_tick = boot_ticks();
    t.count += 1;
    enqueue_locked(&mut t, 0, slot as u32, pid);
    slot as i32
}

pub fn driver_unregister(slot: usize) -> i32 {
/// 閻劍鍩涢幀渚€鈹嶉崝銊︽暈闁库偓閿涘澃yscall 356閿涘鈧倷绮庨崗浣筋啅濞夈劌鍞介懓鍛板殰闊偅鏁為柨鈧妴?/// 缂冾喚鈹栧Σ鎴掔秴娴ｅ棔绗夐崢瀣級閺佹壆绮嶉垾鏂衡偓鏂垮竾缂傗晙绱版担鍨従娴ｆ瑩鈹嶉崝銊﹀瘮閺堝娈?slot 閸欓攱绱撶粔姹団偓?
    let pid = crate::sched::current_pid();
    let mut t = TABLE.lock();
    if slot >= t.slots.len() || !t.slots[slot].active {
        return crate::syscall::ENOENT;
    }
    if t.slots[slot].pid != pid {
        return crate::syscall::EPERM;
    }
    let pid = t.slots[slot].pid;
    t.slots[slot] = Slot::empty();
    t.count = t.count.saturating_sub(1);
    enqueue_locked(&mut t, 1, slot as u32, pid);
    0
}

pub fn driver_set_state(slot: usize, state: DriverState) {
/// 閺囧瓨鏌婃す鍗炲З閻樿埖鈧緤绱欐俊?init 鐎瑰本鍨氶崥搴ｇ枂 Ready閵嗕礁銇戠拹銉х枂 Faulted閿涘鈧?
    let mut t = TABLE.lock();
    if slot < t.slots.len() && t.slots[slot].active {
        let old = t.slots[slot].entry.state;
        t.slots[slot].entry.state = state;
        if old != state {
            let pid = t.slots[slot].pid;
            enqueue_locked(&mut t, 2, slot as u32, pid);
        }
    }
}

pub fn driver_heartbeat(slot: usize) -> i32 {
/// 韫囧啳鐑?touch閿涘澃yscall 353閿涘鈧倷绮庡▔銊ュ斀閼板懓鍤滈煬顐犫偓?
    let pid = crate::sched::current_pid();
    let mut t = TABLE.lock();
    // Slot numbers are stable and never compacted, but `count` shrinks when
    // other drivers unregister. Check against the table length, not `count`.
    if slot >= t.slots.len() || !t.slots[slot].active {
        return crate::syscall::ENOENT;
    }
    if t.slots[slot].pid != pid {
        return crate::syscall::EPERM;
    }
    t.slots[slot].hb_tick = boot_ticks();
    0
}

pub fn driver_cleanup_pid(pid: u32) {
/// 鏉╂稓鈻奸柅鈧崙鐑樻閻ㄥ嫬鍘规惔鏇熺閻炲棴绱板▔銊╂敘鐠?pid 濞夈劌鍞介惃鍕弿闁劎鏁ら幋閿嬧偓渚€鈹嶉崝銊π担宥冣偓?/// 妞瑰崬濮╂潻娑氣柤瀹曗晜绨濋敍鍫熸弓鐠?unregister閿涘鏁遍崘鍛壋閸︺劍顒濋崶鐐存暪閿涘矂妲诲Σ鎴掔秴濞夊嫭绱￠妴?/// 缂冾喚鈹栧Σ鎴掔秴娴ｅ棔绗夐崢瀣級閺佹壆绮嶉敍鍫熜担宥呭娇缁嬪啿鐣鹃敍澶堚偓?
    if pid == 0 {
        return;
    }
    let mut t = TABLE.lock();
    let mut i = 0;
    while i < t.slots.len() {
        if t.slots[i].active && !t.slots[i].entry.kernel && t.slots[i].pid == pid {
            let slot = i;
            let e_pid = t.slots[i].pid;
            t.slots[i] = Slot::empty();
            t.count = t.count.saturating_sub(1);
            enqueue_locked(&mut t, 1, slot as u32, e_pid);
        }
        i += 1;
    }
}

pub fn driver_hb_age(slot: usize) -> i64 {
/// 閺屻儴顕楁す鍗炲З韫囧啳鐑﹂獮鎾窞閿涘潌oot ticks閿涘yscall 355閿涘鈧倹妫ゅ銈喰潻鏂挎礀鐠?errno閵?
    let t = TABLE.lock();
    if slot >= t.slots.len() || !t.slots[slot].active {
        return crate::syscall::ENOENT as i64;
    }
    let pid = t.slots[slot].pid;
    // 用户态驱动进程存活（含系统大任务期间被饿死、尚未轮到调度）→
    // 不判 stale。进程真正退出时 driver_cleanup_pid 已清 slot
    // （active=false），此处只兜底 pid 无效的残留槽。
    if pid != 0 && crate::process::alive(pid) {
        return 0;
    }
    boot_ticks() as i64 - t.slots[slot].hb_tick as i64
}

pub fn driver_count() -> usize {
/// 瀹歌尙娅ョ拋浼粹攳閸斻劍鏆熼敍鍫熸た鐠哄啯蝎閺佸府绱氶妴?
    TABLE.lock().count
}

pub fn driver_capacity() -> usize {
/// 瑜版挸澧犵拋鎯ь槵鐞涖劌顔愰柌蹇ョ礄濡叉垝缍呴弫甯礉閸氼偆鈹栧Σ鏂ょ礆閵?
    TABLE.lock().slots.len()
}

pub fn driver_snapshot_all() -> Vec<DriverEntry> {
/// 韫囶偆鍙庣拋鎯ь槵鐞涖劌鍙忛柈銊π担宥忕礄閸氼偆鈹栧Σ鏂ょ礉閻?`active` 閺嶅洩顔囬敍澶婂煂閺傛澘鍨庨柊宥囨畱 `Vec`閵?/// 鏉堟挸鍤Σ鎴掔秴鎼村繐褰?= 鐠佹澘缍?`slot` 鐎涙顔岄敍灞剧Х鐠愮鈧懏瀵?slot 缁便垹绱╅敍鍫滅瑝閸嬫艾甯囩紓鈺傛Ё鐏忓嫸绱氶妴?
    let t = TABLE.lock();
    let mut out = Vec::with_capacity(t.slots.len());
    for (i, s) in t.slots.iter().enumerate() {
        let mut e = s.entry;
        e.active = s.active;
        e.slot = i as u32;
        out.push(e);
    }
    out
}

pub fn driver_events(out: &mut [DevEvent]) -> usize {
/// 閸欐牔绨ㄦ禒鍫曟Е閸掓绱檚yscall 354閿涘绱伴幏鐤閺堚偓婢?`max` 閺夆€冲煂 `out`閿涘本绔荤粚娲Е閸掓ぜ鈧倽绻戦崶鐐存蒋閺佽埇鈧?
    let mut t = TABLE.lock();
    let n = if t.ev_head <= t.ev_tail {
        t.ev_tail - t.ev_head
    } else {
        EV_CAP - t.ev_head + t.ev_tail
    };
    let n = n.min(out.len());
    for i in 0..n {
        let idx = (t.ev_head + i) % EV_CAP;
        out[i] = t.events[idx];
    }
    t.ev_head = (t.ev_head + n) % EV_CAP;
    n
}
