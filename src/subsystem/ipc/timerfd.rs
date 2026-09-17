// src/subsystem/ipc/timerfd.rs 閳?閸愬懏鐗?timerfd閿涙艾鐣鹃弮璺烘珤閺傚洣娆㈤幓蹇氬牚缁楋讣绱橮2 娴滃娆㈠顏嗗箚閸╁搫楠囬敍澶堚偓?//
// 鐠囶厺绠熼敍鍦爄nux timerfd 閸忕厧顔愮€涙劙娉﹂敍瀛璒SIX 閸忕厧顔愮仦鍌欑娑撳绱氶敍?//   - timerfd_create(clockid, flags)閿涙矮绮庨弨顖涘瘮 CLOCK_MONOTONIC閿涙笨FD_TIMER_ABSTIME 閸?//     settime 閻?flags 娑撳﹨袙闁插鈧倽绻戦崶鐐扮娑?fd閿涘ead 鏉╂柨娲栧鎻掑煂閺堢喐顐奸弫甯礄u64閿涘鈧?//   - timerfd_settime(fd, flags, new, old)閿涙ew = {it_interval, it_value}閿涘牏鎾肩粔鎺炵礆閵?//     it_value==0 閳?disarm閿涙矤lags 娴?0 = TFD_TIMER_ABSTIME閿涘牏绮风€电懓宕熺拫鍐╁焻濮濄垻鍋ｉ敍澶堚偓?//   - timerfd_gettime(fd, curr)閿涙俺绻戦崶?{interval, remaining}閵?//   - read(fd)閿涙碍绉风拹鐟拌嫙鏉╂柨娲?expirations閿涙稒婀崚鐗堟埂閺冨爼妯嗘繅鐑囩礄sleep_until 閸楀繗顔呴敍澶堚偓?//
// 閸掔増婀℃す鍗炲З閿涘牆鍙ч柨顔款啎鐠佲槄绱濋柆鍨帳 IRQ 娑撳﹣绗呴弬鍥敚瀹撳苯顨滈敍澶涚窗
//   timerfd 娑撳秵鏁為崘宀冨殰瀹歌京娈?IRQ 閸ョ偠鐨熼敍灞肩瘍娑撳秷顔€ tick_ap 鐟欙妇顫張顒冦€冮妴淇絜ad/poll 缁涘绶熺痪璺ㄢ柤閸?//   閺堫亜鍩岄張鐔告鐠т即鈧氨鏁?sleep_until 閸楀繗顔呴敍姘辩枂 sleep_until=next_deadline + Blocked 楠?//   timer::add(deadline, pid, tid)閿涘瞼鏁?tick_ap 閻ㄥ嫭妫﹂張澶婅剨閸戞椽鈧槒绶崬銈夊晪閿涘澃leep_until!=0
//   閹靛秴鏁滈柋鎺炵礉婢垛晝鍔х划鍓р€橀敍澶堚偓鍌氭暅闁辨帒鎮楃痪璺ㄢ柤閸ョ偛鍩?read 瀵邦亞骞嗛敍宀冪殶閻?timerfd_check_and_take 闁插秵鏌?
//   閸掋倕鐣鹃垾鏂衡偓鏃囧瀹告彃鍩?next_deadline 閸掓瑧鐤崝?expirations 楠炶绱欓崨銊︽埂濡€崇础閿涘鍣搁幒鎺嶇瑓娑撯偓濞?deadline閵?//   閸ョ姵顒濋幍鈧張澶屽Ц閹椒鎱ㄩ弨褰掑厴閸欐垹鏁撻崷銊ゅ瘜缁捐法鈻奸敍鍧皔scall 娑撳﹣绗呴弬鍥风礆閿涘ick_ap 閸欘亣绀嬬拹锝呮暅闁辨帞鍤庣粙瀣剁礉
//   娑?timer 閸?tick_ap 闂嗘儼鈧箑鎮庨敍灞炬￥ IRQ 閸?SpinLock 濮濆鏀ｆ搴ㄦ珦閵?//
// 楠炶泛褰傚Ο鈥崇€烽敍姘拱鐞涖劎鏁?irq_save_cli 娣囨繃濮㈤敍鍫滅瑢 timer.rs 閻╃鎮撻敍澶堚偓鍌氬礋閺嶉晲绗呴崗鍏呰厬閺傤厼宓嗛崢鐔风摍閿?// 婢舵碍鐗虫稉?timerfd 閻樿埖鈧礁褰ч悽杈ㄥ瘮閺堝鈧懓绻樼粙瀣殰闊偆娈戠痪璺ㄢ柤娣囶喗鏁奸敍宀冩硶閺嶅憡妫ら崗鍙橀煩閸愭瑱绱檛ick_ap 娑撳秶顫張顒冦€冮敍澶堚偓?
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use crate::ipc_port;

pub const TFD_TIMER_ABSTIME: u32 = 0x0001;
/// 缂佹繂顕崡鏇＄殶閹搭亝顒涢悙瑙勭垼韫囨绱檚ettime flags 娴?0閿涘鈧?

pub const TIMERFD_ERR_INVAL: i32 = -22;   // EINVAL
/// 閸愬懏鐗?errno 娑撻缚绀嬮崐鑲╁鐎规熬绱欐稉?syscall.rs errno 鐢悂鍣烘稉鈧懛杈剧礆閵?
pub const TIMERFD_ERR_BADF: i32 = -9;     // EBADF
pub const TIMERFD_ERR_NOMEM: i32 = -12;   // ENOMEM
pub const TIMERFD_ERR_OVERFLOW: i32 = -75; // EOVERFLOW

/// 每个 timerfd 的 evt_port 状态：到期后向该 port 发消息，唤醒 poll/read 等待者。
pub struct TimerFdEntry {
    /// 槽位占用（sleep_until 唤醒路径用）。
    pub used: bool,
    pub owner_pid: u32,
    pub clock: u32,          // 1 = CLOCK_MONOTONIC
    pub interval_ns: u64,    // 周期；0 = one-shot，否则 disarm 后按间隔重臂
    pub next_deadline: u64,  // 绝对截止；0 = 未 armed
    pub expirations: u64,    // 累计到期次数
    pub evt_port: u32,       // stream port：到期后向该端口发消息（唤醒 poll/read）
}
const EMPTY: TimerFdEntry = TimerFdEntry {
    used: false,
    owner_pid: 0,
    clock: 0,
    interval_ns: 0,
    next_deadline: 0,
    expirations: 0,
    evt_port: 0,
};

/// Unsafe-cell 包装：IRQ 关闭期间（irq_save_cli）可安全访问，等价 Linux timerfd 的锁语义。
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

static TIMERFDS: SyncCell<Vec<TimerFdEntry>> = SyncCell::new(Vec::new());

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

/// 鏉╂柨娲?used 濡叉垝缍呴惃鍕紭閹稿洭鎷￠敍娑欐￥閺佸牊蝎鏉╂柨娲?null閵嗗倹澧嶉張澶庣殶閻劎鍋ｉ柈钘夋躬 irq_save_cli
fn entry_ptr(idx: usize) -> *mut TimerFdEntry {
/// 娑撳鏅崠鍝勫敶閿涘本瀵氶柦鍫㈢叚閺嗗倷濞囬悽銊ユ倵閸楀啿銇戦弫鍫滅艾娑撳鏅崠鍝勵樆閿涘本妫ら崚顐㈡倳妞嬪酣娅撻妴?
    unsafe {
        let v = &mut *TIMERFDS.get();
        match v.get_mut(idx) {
            Some(e) if e.used => e as *mut TimerFdEntry,
            _ => core::ptr::null_mut(),
        }
    }
}

pub fn timerfd_create(owner: u32, clock: u32, flags: u32) -> Result<usize, i32> {
/// 閸掓稑缂?timerfd閵嗕竣lock 娴犲懏鏁幐?CLOCK_MONOTONIC(1)閿涙稖绻戦崶鐐躲€冪槐銏犵穿閿涘牓娼?fd閿涘鈧?
    if clock != 1 {
        return Err(TIMERFD_ERR_INVAL);
    }
    if flags & !TFD_TIMER_ABSTIME != 0 {
        return Err(TIMERFD_ERR_INVAL);
    }
    let port = ipc_port::port_create_with_class(ipc_port::RtClass::Control)
        .ok_or(TIMERFD_ERR_NOMEM)?;
    if ipc_port::port_setopt(port, ipc_port::PORT_OPT_STREAM).is_err() {
        ipc_port::port_close_recv(port);
        ipc_port::port_close_send(port);
        return Err(TIMERFD_ERR_INVAL);
    }
    let flags_save = irq_save_cli();
    let idx = unsafe {
        let v = &mut *TIMERFDS.get();
        if let Some(i) = v.iter().position(|e| !e.used) {
            v[i] = TimerFdEntry {
                used: true,
                owner_pid: owner,
                clock,
                interval_ns: 0,
                next_deadline: 0,
                expirations: 0,
                evt_port: port,
            };
            i
        } else {
            v.push(TimerFdEntry {
                used: true,
                owner_pid: owner,
                clock,
                interval_ns: 0,
                next_deadline: 0,
                expirations: 0,
                evt_port: port,
            });
            v.len() - 1
        }
    };
    irq_restore(flags_save);
    Ok(idx)
}

/// settime：arm/disarm。flags 含 TFD_TIMER_ABSTIME 时 value_ns 为绝对时间，否则相对 now。
/// 返回 {interval, remaining}；remaining 为剩余时间，未 armed 时为 0。
pub fn timerfd_arm(idx: usize, flags: u32, interval_ns: u64, value_ns: u64, now: u64)
    -> Result<(u64, u64), i32> {
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            let e = &mut *p;
            let old = (e.interval_ns, e.remaining_locked(now));
            if value_ns == 0 {
                // disarm閿涙碍绔婚崨銊︽埂娑撳孩鍩呭銏㈠仯閿涙稑鍑＄槐顖溞濋惃?expirations 娣囨繄鏆€閿涘湢inux 鐠囶厺绠熼敍?                // disarm 閸?read 娴犲秷绻戦崶鐐插坊閸欐彃鍩岄張鐔割偧閺佸府绱濋梾蹇撴倵闂冭顢ｉ敍澶堚偓?
e.interval_ns = 0;
                e.next_deadline = 0;
            } else {
                let deadline = if flags & TFD_TIMER_ABSTIME != 0 {
                    value_ns
                } else {
                    now.saturating_add(value_ns)
                };
                e.interval_ns = interval_ns;
                e.next_deadline = deadline;
                }
                e.expirations = 0; // 闁插秵鏌?arming 濞撳懐鈹栭崢鍡楀蕉鐠佲剝鏆熼敍鍦爄nux 鐞涘奔璐熼敍?
            Ok(old)
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_get(idx: usize, now: u64) -> Result<(u64, u64), i32> {
/// gettime閿涙俺绻戦崶?{interval, remaining}閵嗗倸鍘涢崑姘濞嗏€冲煂閺堢喓绮ㄧ粻妤嬬礉娣囨繆鐦?remaining>=0閵?
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            let e = &mut *p;
            e.settle_locked(now);
            Ok((e.interval_ns, e.remaining_locked(now)))
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_check_and_take(idx: usize, now: u64) -> Result<u64, i32> {
/// 濡偓閺屻儱鑻熷☉鍫ｅ瀭閸掔増婀″▎鈩冩殶閿涘澁ead 閻㈩煉绱氶妴鍌濆瀹告彃鍩?next_deadline 閸掓瑧鐤崝鐘辩濞嗏€宠嫙闁插秵甯?閸嬫粍顒涢敍?/// 鏉╂柨娲栭崣顖涚Х鐠愬湱娈?expirations閿涘牆褰查懗?0閿涘矁銆冪粈鍝勭毣閺堫亜鍩岄張鐕傜礆閵嗗倽鐨熼悽銊︽煙閸?0 閺冩儼铔?sleep_until閵?
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            let e = &mut *p;
            e.settle_locked(now);
            let n = e.expirations;
            e.expirations = 0;
            Ok(n)
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_readable(idx: usize, now: u64) -> bool {
/// 娴犲懏顥呴弻銉︽Ц閸氾箑褰茬拠浼欑礄poll 閻㈩煉绱氶敍姘崇箲閸?0/1閿涘奔绗夊☉鍫ｅ瀭閵?
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            false
        } else {
            let e = &mut *p;
            e.settle_locked(now);
            e.expirations > 0
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_deadline(idx: usize) -> Result<u64, i32> {
/// 瑜版挸澧?armed 閻?next_deadline閿涘澁ead 闂冭顢ｅ▔銊ュ斀閻㈩煉绱氶敍? = 閺?armed閵?
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            Ok((&*p).next_deadline)
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_close(idx: usize) {
/// 閸忔娊妫撮敍姘跺櫞閺€?port閿涘本蝎娴ｅ秶鐤嗙粚鎭掆偓鍌滅搼瀵板懍鑵戦惃鍕殠缁嬪鏁遍崥鍕殰瀹稿弶鏁為崘宀€娈?timer 閺夛紕娲伴崚鐗堟埂閸炪倝鍟嬮敍?/// 閸炪倝鍟嬮崥?read 鐠侯垰绶為崣鎴犲箛 fd 瀹告彃鍙ч梻顓＄箲閸?EBADF閵?
    let f = irq_save_cli();
    unsafe {
        let v = &mut *TIMERFDS.get();
        if let Some(e) = v.get_mut(idx) {
            if e.used {
                ipc_port::port_close_recv(e.evt_port);
                ipc_port::port_close_send(e.evt_port);
                *e = EMPTY;
            }
        }
    }
    irq_restore(f);
}

pub fn timerfd_valid(idx: usize) -> bool {
/// 濡叉垝缍呴弰顖氭儊閺堝鏅ラ敍鍧抎 閺嶏繝鐛欐潏鍛И閿涘鈧?
    let f = irq_save_cli();
    let ok = unsafe { TIMERFDS.get().as_ref().unwrap().get(idx).map_or(false, |e| e.used) };
    irq_restore(f);
    ok
}

impl TimerFdEntry {
    fn settle_locked(&mut self, now: u64) {
    /// 閸掔増婀＄紒鎾剁暬閿涙俺瀚?now >= next_deadline閿涘瞼鐤崝?expirations 楠炶埖瀵?interval 闁插秵甯撻幋?disarm閵?    /// 娴犲懍瀵岀痪璺ㄢ柤閿涘澃yscall 娑撳﹣绗呴弬鍥风礆鐠嬪啰鏁ら敍瀹╮q_save_cli 娣囨繃濮㈤妴?
        if self.next_deadline == 0 || now < self.next_deadline {
            return;
        }
        self.expirations += 1;
        if self.interval_ns > 0 {
            let step = self.interval_ns;
            // 閸涖劍婀″Ο鈥崇础閿涙碍瀵滈弫瀛樻殶閸婂秴鎳嗛張鐔奉嚠姒绘劕鍩?now 娑斿鎮楅惃鍕瑓娑撯偓娑擃亝鍩呭銏㈠仯閿涘矂浼╅崗宥嗙磽缁夋眹鈧?
            let base = self.next_deadline;
            let elapsed = now.saturating_sub(base);
            let periods = elapsed / step + 1;
            self.next_deadline = base.saturating_add(step.saturating_mul(periods));
        } else {
            self.next_deadline = 0;
            // one-shot閿涙艾鍩岄張鐔峰祮閸嬫粍顒涢妴?
        }
    }

    fn remaining_locked(&self, now: u64) -> u64 {
    /// 閸撯晙缍戠痪宕囶潡閿涘牆宕熺拫鍐跨礆閿涙稒婀?armed 鏉╂柨娲?0閵?
        if self.next_deadline == 0 {
            0
        } else {
            self.next_deadline.saturating_sub(now)
        }
    }
}
