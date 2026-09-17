// src/core/klog.rs 閳?瀵倹顒炴稉鎻掑經閺冦儱绻旈敍鍧榣og閿?//
// 閸斻劍婧€閿涙erial_line 濮ｅ繑顐肩拫鍐暏闁棄鎮撳銉ㄧ枂鐠囥垹鍟?UART閿涘矂鐝０鎴炴）韫囨绱欑紓娲€?閹广垹鍙?娑撴艾濮熼幍鎾跺仯閿?// 娴兼碍濡搁崘鍛壋鐠侯垰绶為幏鏍у煂娑撴彃褰涢柅鐔峰閵嗗倹婀板Ο鈥虫健閹绘劒绶?pending 閻滎垰鑸扮紓鎾冲暱閿?//   - klog::push(msg)閿涙俺绻?pending 缂傛挸鍟块敍鍫濆彠娑擃厽鏌囬敍灞炬￥闁夸礁绨敍灞藉讲閸︺劋鎹㈡担鏇氱瑐娑撳鏋冪拫鍐暏閿?//   - klog::drain()閿涙碍濡?pending 閸愬懎顔愰幍褰掑櫤閸愭瑤瑕嗛崣锝忕礄閻?PIT tick 閸涖劍婀￠幀褑鐨熼悽顭掔礆
// 缁毖勨偓銉ㄧ熅瀵板嫸绱檆rash_dump / 鏉╂稓鈻肩紒鍫燁剾 / 閹广垹鍙嗘径杈Е閿涘绮涚挧?serial_line 閸氬本顒為崘娆欑礉
// 娣囨繆鐦?panic 閻滄澘婧€娑撳秳娑敍娑欐珮闁碍妫╄箛妤嬬礄鏉╂劘顢戦張鐔荤槚閺傤叏绱氱挧?klog_line 瀵倹顒為妴?//
// 楠炶泛褰傚Ο鈥崇€锋稉?dmesg 閻╃鎮撻敍姘礋閺嶉晲绗呴悽銊ｂ偓灞藉彠娑擃厽鏌囬妴宥勭箽鐠囦礁鍟撻崢鐔风摍閿涙稐鑵戦弬顓濈瑐娑撳鏋冨畵灞筋殰鐎瑰鍙?
// 閿涘潷ushfq 鐠囪鍩?IF=0 閳?cli 缁岀儤鎼锋担?閳?閹垹顦?0閿涘鈧倷绗夊鏇炲弳闁夸礁绨敍鍫熸）韫囨妲搁崣璺虹摍鐠у嫭绨敍澶堚偓?
use core::cell::UnsafeCell;

struct SyncCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncCell<T> {}
impl<T> SyncCell<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    fn get(&self) -> *mut T {
        self.0.get()
    }
}

const PENDING_CAP: usize = 16 * 1024;
/// pending 鏉堟挸鍤紓鎾冲暱閿涙艾鐡ч懞鍌滃箚閵嗗倹寮ч弮鏈垫丢閺堚偓閺冄嶇礄娣囨繃娓堕弬棰佷繆閹垽绱氶妴?

struct Pending {
    buf: [u8; PENDING_CAP],
    head: usize,
    len: usize,
}

impl Pending {
    const fn new() -> Self {
        Pending {
            buf: [0u8; PENDING_CAP],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, msg: &str) {
        let mut i = 0usize;
        while i < msg.len() {
        // 閺佺顢戦敍鍫濇儓 \r\n閿涘绻€妞よ鐣弫鏉戝晸閸忋儻绱辩粚娲？娑撳秷鍐婚弮璺哄帥娑撱垺娓堕弮褍鍟€鐠囨洏鈧?
            if self.len >= PENDING_CAP {
                self.drop_oldest();
                continue;
            }
            let wr = (msg.len() - i).min(PENDING_CAP - self.len);
            let pos = (self.head + self.len) % PENDING_CAP;
            let first = (PENDING_CAP - pos).min(wr);
            self.buf[pos..pos + first].copy_from_slice(&msg.as_bytes()[i..i + first]);
            if wr > first {
                self.buf[..wr - first].copy_from_slice(&msg.as_bytes()[i + first..i + wr]);
            }
            self.len += wr;
            i += wr;
        }
        // 鏉╄棄濮?\r\n
        for b in [b'\r', b'\n'] {
            if self.len >= PENDING_CAP {
                self.drop_oldest();
            }
            let pos = (self.head + self.len) % PENDING_CAP;
            self.buf[pos] = b;
            self.len += 1;
        }
    }

    fn drop_oldest(&mut self) {
        if self.len > 0 {
            self.head = (self.head + 1) % PENDING_CAP;
            self.len -= 1;
        }
    }

    fn take_all(&mut self, out: &mut [u8]) -> usize {
    /// 閸欐牕鍤崗銊╁劥瀵板懎鍟撻崘鍛啇閸?`out`閿涘牐绻戦崶鐐茬摟閼哄倹鏆熼敍澶堚偓?
        let n = self.len.min(out.len());
        for i in 0..n {
            out[i] = self.buf[(self.head + i) % PENDING_CAP];
        }
        self.head = (self.head + n) % PENDING_CAP;
        self.len -= n;
        n
    }
}

static PENDING: SyncCell<Pending> = SyncCell::new(Pending::new());

#[inline]
fn irq_save_cli() -> u64 {
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    flags
}

#[inline]
fn irq_restore(flags: u64) {
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
}

pub fn log_line(msg: &str) {
/// 瀵倹顒為弮銉ョ箶閿涙俺绻?dmesg ring + pending 娑撴彃褰涚紓鎾冲暱閿涘牅绗夌粩瀣祮閸愭瑱绱濋悽?tick drain閿涘鈧?/// 閸欘垰婀禒璁崇秿娑撳﹣绗呴弬鍥殶閻㈩煉绱欐稉顓熸焽閵嗕焦瀵旈柨浣碘偓浣告儙閸斻劍妫張鐕傜礆閿涘本妫ら崼鍡楀瀻闁板秲鈧?
    log_line_at(crate::dmesg::LOG_INFO, msg);
}

pub fn log_line_at(level: u8, msg: &str) {
/// 鐢妇楠囬崚顐ゆ畱瀵倹顒為弮銉ョ箶閿涙瓰mesg ring 閹稿甯痪褍鍩嗙拋鏉跨秿 + pending 娑撴彃褰涚紓鎾冲暱閵?/// err.rs 閻ㄥ嫰鏁婄拠?闂勫秶楠?鐠€锕€鎲＄紒鐔剁鐠ф媽绻栭柌宀嬬礉娣囨繆鐦?[err:閳ヮ泝 閼宠棄婀稉鎻掑經鐎圭偞妞傞惇瀣煂閵?
    crate::dmesg::log(level, msg);
    let flags = irq_save_cli();
    unsafe {
        (*PENDING.get()).push(msg);
    }
    irq_restore(flags);
}

pub fn drain() {
/// 閹?pending 閸愬懎顔愰幍褰掑櫤閸愭瑤瑕嗛崣锝冣偓鍌滄暠 PIT tick 閸涖劍婀￠幀褑鐨熼悽顭掔礄time::tick 閸愬拑绱氶妴?/// 娑撳秷顩﹂崷銊ュ嚒閹镐焦婀佹稉鎻掑經闁?娑擃厽鏌囬崗鎶芥４鏉╁洣绠欓惃鍕熅瀵板嫰鍣告径宥堢殶閻㈩煉绱檇rain 閼奉亣闊╅弰顖氭倱濮濄儰瑕嗛崣锝呭晸閿涘鈧?
    let flags = irq_save_cli();
    let n = unsafe { (*PENDING.get()).len };
    if n == 0 {
        irq_restore(flags);
        return;
    }
    let mut out = [0u8; 512];
    let got = unsafe { (*PENDING.get()).take_all(&mut out) };
    irq_restore(flags);
    if got > 0 {
        crate::idt::serial_write(core::str::from_utf8(&out[..got]).unwrap_or(""));
    }
}

pub fn pending_len() -> usize {
/// pending 缂傛挸鍟胯ぐ鎾冲鐎涙濡弫甯礄鐠囧﹥鏌囬悽顭掔礆閵?
    let flags = irq_save_cli();
    let n = unsafe { (*PENDING.get()).len };
    irq_restore(flags);
    n
}
