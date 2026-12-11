// services/compd/src/main.rs — wire 总线守护（M2 收官 + M3 seat）。
//
// 职责：
//   · 注册 `svc:ui`，接住客户端的 event port（回复按 `SYS_PORT_PEER` 定发送者）；
//   · 对象表（buffer / surface / window）与合成（见 objects.rs）；
//   · seat（M3）：鼠标环 "usbmouse" + 内核原始 scancode 队列（760）→
//     pointer/keyboard 事件按焦点投给客户端。
//
// 输入所有权（M3 的关键决定）：
//   · 鼠标：直接消费内核写的 "usbmouse" 共享环（devmgr 按名 attach），
//     和 console 服务用的是同一个数据面；GUI 模式下 console 不接管显示，
//     不会跟这里抢。
//   · 键盘：**不用** kbdout（那是 tty 的 UTF-8 环），而是走 760
//     `SYS_INPUT_SCAN_POP` 拿原始 Set-1 码。两条队列互不消费，所以
//     GUI 会话与文本控制台可以同时活着，谁也不吃谁的事件。
//
// 焦点策略（M3 最小版，Workbench 会替换）：指针按下时把焦点给指针命中的
// 最上层 surface 的 owner；键盘事件只投给焦点客户端。没有焦点时键事件丢弃。

use libsystem::api;
use libwire::proto::{
    data, clip, display, err, output, seat, session, system, window, WireHdr, HDR_LEN, MAX_CAPS,
    MSG_MAX,
};

mod objects;

const EPOCH: u32 = 1;
/// 本版本支持的 ABI 号（与客户端 `HELLO.version` 对齐）。
const ABI_VERSION: u32 = 2;
/// 指针环里绝对坐标的满量程（内核 hidmouse 写入 0..=0x7FFF）。
const MOUSE_MAX: u32 = 0x7FFF;
const MOUSE_SHM: &[u8] = b"usbmouse\0";

/// `GET_GLOBALS` 快照（§2.3：≤64 项 `{atom, interface, version}`）。
/// 只列**已实现**的接口：display/surface/window/buffer/seat。
/// 新增接口时同时改这里与 `libwire::proto::display::atom`。
const GLOBALS: &[(u32, u32, u32)] = &[
    (display::atom::DISPLAY, 0, 1),
    (display::atom::SURFACE, 1, 1),
    (display::atom::WINDOW, 2, 1),
    (display::atom::BUFFER, 3, 1),
    (display::atom::SEAT, 4, 1),
];

struct Client {
    id: u32,
    /// 连接方 pid（内核认证的发送者，来自 SYS_PORT_PEER），回复按它路由。
    pid: u32,
    events: i64,
    /// `seat::GET_POINTER` 给的指针事件端口（0 = 没注册）。
    pointer: i64,
    /// `seat::GET_KEYBOARD` 给的键盘事件端口（0 = 没注册）。
    keys: i64,
    /// `seat::GET_TOUCH` 给的触摸事件端口（0 = 没注册）。
    touch: i64,
}

/// 一条**全局快捷键**（§11.7）：客户端注册"这个键先给我，别投给焦点窗口"。
///
/// `mods` 只可能是 `system::HK_ALT`（协议注释里写了原因：用户态能拿到的
/// 只有内核解码后的字节，Ctrl/Shift 与字母不可分）。`code` 是那个字节，
/// `object` 是注册时带的编号，原样回传给注册者用于区分自己的多条。
struct Hotkey {
    owner: u32,
    mods: u8,
    code: u8,
    object: u32,
}

/// 单进程注册上限（一个客户端发疯也塞不满全局表）。
const HOTKEY_MAX_PER_PID: usize = 16;
/// 全局上限。
const HOTKEY_MAX: usize = 64;

/// 查表：Alt 前缀下这个字节是不是别人注册过的全局键。
fn hotkey_hit(hotkeys: &[Hotkey], b: u8) -> Option<(u32, u32)> {
    hotkeys
        .iter()
        .find(|h| h.mods & system::HK_ALT != 0 && h.code == b)
        .map(|h| (h.owner, h.object))
}

/// 心跳用：上一次打点（秒）与键队列累计取到的笔数。
static HB_SEC: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static POP_N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 键盘轮询段被执行的次数（区分"没走到这段"与"走了但取不到"）。
static KPASS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn send_to(cap: i64, op: u16, object: u32, seq: u32, payload: &[u8]) {    if cap <= 0 {
        return;
    }
    let hdr = WireHdr::new(op, object, seq, payload.len() as u32, 0);
    let mut out = Vec::with_capacity(HDR_LEN + payload.len());
    out.extend_from_slice(&hdr.encode());
    out.extend_from_slice(payload);
    // 事件端口满时内核返回 EAGAIN（Control 纪律）。早前直接忽略返回值，
    // 一次没投进去客户端就永远等不到 EV_FRAME_DONE——表现为“应用卡死”。
    // 这里有限重试，仍失败才丢并留下一条可查的日志。
    for try_i in 0..64 {
        let rc = unsafe { api::port_send(cap, out.as_ptr(), out.len(), core::ptr::null(), 0) };
        if rc >= 0 {
            return;
        }
        if try_i == 63 {
            println!("[compd] event drop op=0x{op:04x} object={object} rc={rc}");
            return;
        }
        std::thread::sleep(core::time::Duration::from_millis(1));
    }
}

// ===== "usbmouse" 环（8 字节定长；与 kernel/platform/hidmouse.rs 布局一致） =====

/// 把当前工作区号推给所有外壳（名下带 panel 的客户端）。顶栏的桌面指示
/// 靠它点亮，热键切换与 `SET_WORKSPACE` 走同一条路径。
fn broadcast_workspace(clients: &[Client], objs: &crate::objects::Objects, index: u32) {
    let body = index.to_le_bytes().to_vec();
    for pid in objs.panel_owners() {
        if let Some(c) = clients.iter().find(|c| c.pid == pid) {
            send_to(c.events, window::EV_WORKSPACE, 0, 0, &body);
        }
    }
}


/// `send_to` 的带 cap 版本（`svc:session` 发票用：票必须随消息一起搬过去，
/// 客户端才拿得到一张内核对象）。
fn send_to_caps(cap: i64, op: u16, object: u32, seq: u32, payload: &[u8], caps: &[u32]) {
    if cap <= 0 {
        return;
    }
    let flags = if caps.is_empty() { 0 } else { libwire::proto::flags::HAS_CAP };
    let hdr = WireHdr::new(op, object, seq, payload.len() as u32, caps.len() as u8);
    let mut hdr = hdr;
    hdr.flags = flags;
    let mut out = Vec::with_capacity(HDR_LEN + payload.len());
    out.extend_from_slice(&hdr.encode());
    out.extend_from_slice(payload);
    let rc = unsafe {
        api::port_send(
            cap,
            out.as_ptr(),
            out.len(),
            if caps.is_empty() { core::ptr::null() } else { caps.as_ptr() },
            caps.len(),
        )
    };
    if rc < 0 {
        println!("[compd] event(cap) drop op=0x{op:04x} rc={rc}");
    }
}
struct MouseRing {
    ptr: *mut u8,
    cap: u32,
}

impl MouseRing {
    fn attach() -> Option<MouseRing> {
        let shm = unsafe { api::devmgr_lookup(MOUSE_SHM.as_ptr() as *const i8) };
        if shm <= 0 {
            println!("[compd] usbmouse 环不存在（lookup={shm}），无指针");
            return None;
        }
        let va = unsafe { api::devmgr_attach(shm as u64) };
        if va <= 0 {
            println!("[compd] usbmouse attach 失败 ({va})");
            return None;
        }
        let ptr = va as *mut u8;
        let cap = unsafe { core::ptr::read_volatile((ptr as *const u32).add(2)) };
        if cap < 16 || !cap.is_power_of_two() {
            return None;
        }
        println!("[compd] usbmouse attached cap={cap}");
        Some(MouseRing { ptr, cap })
    }

    /// 回报 (x, y, buttons, wheel, rel)。
    /// `rel=true` 表示这是 boot 鼠标的相对记录（`[1]=dx [2]=dy`，i8），
    /// `rel=false` 是 tablet 的绝对定位（`[1..2]=X [3..4]=Y` 16 位）。
    fn next(&mut self) -> Option<(u16, u16, u8, i8, bool)> {
        unsafe {
            let head = core::ptr::read_volatile(self.ptr as *const u32);
            let tail = core::ptr::read_volatile((self.ptr as *const u32).add(1));
            if head == tail {
                return None;
            }
            let mask = self.cap - 1;
            let rd = |i: u32| core::ptr::read_volatile(self.ptr.add(16 + ((head + i) & mask) as usize));
            let btn = rd(0);
            let rel = rd(7) == 1;
            let (x, y, dz) = if rel {
                // 相对：dx/dy/dz 是 i8，按 8 位取（不拼 16 位，否则符号位丢）
                (rd(1) as u16, rd(2) as u16, rd(3) as i8)
            } else {
                (
                    rd(1) as u16 | ((rd(2) as u16) << 8),
                    rd(3) as u16 | ((rd(4) as u16) << 8),
                    rd(5) as i8,
                )
            };
            core::ptr::write_volatile(self.ptr as *mut u32, (head + 8) & mask);
            Some((x, y, btn, dz, rel))
        }
    }
}

/// 指针 grab（1.4）：某客户端在一次按下之后把指针"拿走"。
///
/// 与 Win32 的 `SetCapture` 一样是**隐式**的：松开所有键就结束；confine 对应
/// `ClipCursor`，把指针夹在矩形里（拖动选区时指针不会掉出正文区）。
#[derive(Clone, Copy)]
struct Grab {
    owner: u32,
    /// 收事件的 surface（客户端用它把 motion 分给对应窗口）。
    surface: u32,
    /// 该 surface 的屏幕原点：局部坐标 = 指针 − 原点。
    origin: (u32, u32),
    /// 指针允许活动的屏幕矩形；None = 不限。
    confine: Option<(u32, u32, u32, u32)>,
}

/// seat 状态：指针位置/按键、当前 hover 的客户端、焦点客户端。
struct Seat {
    x: u32,
    y: u32,
    buttons: u8,
    hover: Option<u32>,
    focus: Option<u32>,
    grab: Option<Grab>,
    /// 键盘 grab（§2.3）：`(owner_pid, flags)`。有值时按键一律投给它，
    /// 不看焦点；`flags` bit0 是 exclusive（系统快捷键也让路）。
    key_grab: Option<(u32, u32)>,
    /// 拖放（§6.13）：`(源 owner, 文本载荷)`。源按下已有选区开始拖时设；
    /// 松手派发落点后清。期间指针照常走 hit（源一般没有 grab）。
    drag: Option<(u32, Vec<u8>)>,
    /// 拖放落点高亮（§6.14 追补）：当前"指针正悬在谁身上"。变化的瞬间给
    /// 旧/新 owner 各发一条 `EV_DRAG_OVER`，高亮**由落点客户端用 ObjectUI
    /// 自己画**。合成器不再自己往像素里画框——那条路（frames 超高 z）在真机
    /// 上框确实进了打包缓冲、也 flush 了，但屏上就是不出现，见 §6.13 备注。
    drag_over: Option<u32>,
    key_mods: u32,
    /// 上一次已经投递过 MOTION 的坐标：指针没动就不该再发事件
    /// （以前每个主循环都发一次，客户端被"原地 motion"灌满，compd
    /// 自己也一直在收消息，变成忙循环）。
    sent_motion: Option<(u32, u32)>,
    /// 上一次投递 MOTION 的时刻（毫秒）：motion 节流用。鼠标报表可以几百
    /// 条/秒，每条都让客户端整窗重排的话（桌面 1920×1080 的 CPU 光栅）
    /// 合成器会被拖住、指针反而发涩。上限 50 Hz 对 hover 足够。
    motion_ms: u64,
    /// 触摸合成（没有真触摸设备时用指针按下/抬起/移动合成单指流）：
    /// 按下时的 owner 与窗口局部坐标，抬手指时还要用它回 `EV_TOUCH_UP`。
    touch_owner: Option<u32>,
    touch_local: (i32, i32),
}

impl Seat {
    fn new() -> Self {
        Seat {
            x: 0,
            y: 0,
            buttons: 0,
            hover: None,
            focus: None,
            grab: None,
            key_grab: None,
            drag: None,
            drag_over: None,
            key_mods: 0,
            sent_motion: None,
            motion_ms: 0,
            touch_owner: None,
            touch_local: (0, 0),
        }
    }
}

fn client_by_pid(clients: &[Client], pid: Option<u32>) -> Option<&Client> {
    let pid = pid?;
    clients.iter().find(|c| c.pid == pid)
}

fn main() {
    let req = unsafe { api::port_create(0) };
    if req < 0 {
        println!("[compd] port_create failed: {req}");
        return;
    }
    // 输入耦合端口（内核 PORT_OPT_INPUT_WAKE=3）：键盘字节到达时内核会把
    // 正在本端口上阻塞收消息的本线程唤醒。Wayland 合成器 poll 输入设备 fd
    // 是同一件事；有了它，主循环可以长睡等消息，按键却仍能立刻投递，
    // 不再靠 1–8ms 超时轮询兜底（GUI 下所有程序输入都慢的根因之一）。
    let r = unsafe { api::port_setopt(req, 3) };
    println!("[compd] input-wake port opt -> {r}");
    // 消息头盖章（内核 PORT_OPT_WIRE_SENDER=4）：内核在 port_send 的同一刻
    // 把发送者 pid 写进 wire 头 `sender`。共享端口上每条消息都多付一次
    // SYS_PORT_PEER（150 条/秒就是 150 次额外陷出），这一步把它省掉。
    let r = unsafe { api::port_setopt(req, 4) };
    println!("[compd] wire-sender port opt -> {r}");
    let ns = unsafe { api::ns_create(abi::ipc::SVC_NS_UI.as_ptr()) };
    if ns < 0 {
        println!("[compd] ns_create failed: {ns}");
        return;
    }
    let r = unsafe { api::ns_register(ns, req) };
    if r < 0 {
        println!("[compd] ns_register failed: {r}");
        return;
    }
    // 同一端口上再挂一个名字：`svc:session`（锁屏凭据，§6.2）。
    // 名字只是入口；真正的凭据是 ACQUIRE 之后领到的票（内核 ShmRegion cap）。
    let r = unsafe {
        api::ns_register_named(ns, abi::ipc::SVC_NS_SESSION.as_ptr(), req)
    };
    println!("[compd] ns_register_named(svc:session) -> {r}");
    // 票本体：4KiB 共享内存，只当作不可伪造的身份标记（谁也不映射/不写）。
    let ticket = unsafe { api::ipc_shm_create(session::TICKET_BYTES) };
    if ticket < 0 {
        println!("[compd] session ticket create failed: {ticket}");
        return;
    }
    let mouse = MouseRing::attach();
    println!("[compd] ready (svc:ui) abi={ABI_VERSION}");

    let mut clients: Vec<Client> = Vec::new();
    let mut next_id: u32 = 1;
    let mut objects = objects::Objects::new(ticket as i64);
    // 上一次推给外壳的窗口列表；变了才推（面板客户端不需要轮询）。
    let mut list_cache: Vec<u8> = Vec::new();
    let mut seat = Seat::new();
    // 挂起的 Esc 字�?（区分"单独 Esc"与"Alt 前缀"）：GUI 收的是内核解码后的
    // 字节，Alt+Tab 表现为 ESC 后跟 TAB 两个字节。
    let mut esc_pend: Option<(u8, u64)> = None;
    // 上一轮是否处于锁屏态（解锁那一刻做焦点交还，见主循环开头）。
    let mut was_locked = false;
    let mut mouse = mouse;
    let mut attach_tries: u32 = 0;
    let mut reports: u64 = 0;
    /// 滚轮事件日志计数（只打前几条，确认链路通了就够）。
    let mut axis_log: u32 = 0;
    // confine 夹紧计数（只在前几条与每 64 条打日志，拖动时它会有几百次）。
    let mut clamp_n: u32 = 0;
    // 自适应空闲退避：主循环靠 `port_recv_timeout` + 每轮轮询输入字节来压低
    // 按键延迟，代价是空闲时也 1ms 一圈（实测 kpas≈970/s，TCG 上等于把 CPU
    // 烧在空转里，真正的合成反而排不上）。连续既没有消息也没有输入时把超时
    // 放到 8ms，一旦有消息/字节立刻回到 1ms——按键延迟上界还是毫秒级。
    let mut idle: u32 = 0;

    /// 系统剪贴板（文本，进程级一份）。取 X11 的"合成器留副本"简化模型：
    /// 设置时广播给所有客户端，各自缓存，粘贴不再回合成器要数据。见 §6.16。
    let mut clipboard: Vec<u8> = Vec::new();

    /// 客户端注册的全局快捷键（§11.7）。按键先查这张表再查 `SYS_KEYS`：
    /// 系统键是合成器自己的功能（Alt+Tab/Alt+1..4），必须优先；用户热键
    /// 只在系统表没命中时才吞。
    let mut hotkeys: Vec<Hotkey> = Vec::new();

    let mut buf = [0u8; MSG_MAX];
    let mut capbuf = [0u32; MAX_CAPS];
    // 窗口列表只可能在"处理过一条消息"之后变（窗口生灭/几何/焦点全部走
    // Wire），所以列表体不再每轮重算一遍 JSON 并逐字节比较 —— 那是每轮
    // 一次 Vec 分配 + 比较。`list_dirty` 在收到消息时置位，首个循环也置位。
    let mut list_dirty = true;
    // 心跳的秒数检查也按轮数抽样：`now_ms()` 是两次 clock_gettime，每轮都付
    // 在 1000 轮/秒的热循环里不划算。64 轮一次：忙时（1ms 超时）约 1s 一行，
    // 空闲（16ms 超时）约 1s 一行，心跳节奏基本不变。
    let mut hb_tick: u32 = 0;

    loop {
        // 帧点：把上一轮攒下的 damage 到点补合成（`FORMA_FRAME_MS=0` 时是空操作）
        objects.frame_tick();
        // 每 1s 打一行心跳：合成器主循环是否还在转、键队列取到过几笔。
        // 之前"终端起来后鼠标/键盘全哑"无法区分"compd 卡死"与"键没进
        // 内核队列"，这一行把两者分开。
        hb_tick = hb_tick.wrapping_add(1);
        if hb_tick % 64 == 0 {
            let t = now_ms() / 1000;
            let last = HB_SEC.load(core::sync::atomic::Ordering::Relaxed);
            if t != last {
                HB_SEC.store(t, core::sync::atomic::Ordering::Relaxed);
                let (pn, pms) = objects.present_stats();
                use core::sync::atomic::Ordering as O;
                println!(
                    "[compd] hb t={} pops={} kpas={} pr={} pms={} f={} d={} c={} p={} b={} focus={} size={}x{} lrect={}x{} q={} cp={} cpms={} pace={} vb={} rel={} pl={} rcv={} vask={} wf={} shd={} gen={} cnt={}",
                    t,
                    POP_N.load(O::Relaxed),
                    KPASS.load(O::Relaxed),
                    pn,
                    pms,
                    objects::STAT_FILL.load(O::Relaxed),
                    objects::STAT_DRAW.load(O::Relaxed),
                    objects::STAT_CURSOR.load(O::Relaxed),
                    objects::STAT_PACK.load(O::Relaxed),
                    objects::STAT_BLIT.load(O::Relaxed),
                    seat.focus.map(|v| v as i64).unwrap_or(-1),
                    objects.size().0,
                    objects.size().1,
                    objects::STAT_LASTW.load(O::Relaxed),
                    objects::STAT_LASTH.load(O::Relaxed),
                    objects::STAT_QUADS.load(O::Relaxed),
                    objects::STAT_CP.load(O::Relaxed),
                    objects::STAT_CP_MS.load(O::Relaxed),
                    objects::STAT_PACE.load(O::Relaxed),
                    objects::STAT_VB_SEQ.load(O::Relaxed),
                    objects::STAT_RELEASE.load(O::Relaxed),
                    objects::STAT_PLANE.load(O::Relaxed),
                    objects::STAT_RECV.load(O::Relaxed),
                    objects::STAT_VBASK.load(O::Relaxed),
                    objects.fade_frames(),
                    objects::STAT_SHD.load(O::Relaxed),
                    objects::STAT_SHGEN.load(O::Relaxed),
                    objects::STAT_CNT.load(O::Relaxed)
                );
            }
        }
        // 窗口列表（生灭/焦点/几何）变了就推给拥有 panel 的外壳客户端。
        // 放在每轮开头：上一轮无论走哪条分支（含 `continue`）都能被看到，
        // 而 recv 有 4ms 超时，最坏延迟一帧。
        // 只在"上一轮处理过消息"时重算（见 list_dirty 的说明）。
        if list_dirty {
            list_dirty = false;
            let list = objects.list_body();
            if list != list_cache {
                list_cache = list.clone();
                for c in &clients {
                    if objects.has_role(c.pid, window::role::PANEL) {
                        send_to(c.events, window::EV_WINDOW_LIST, 0, 0, &list);
                    }
                }
            }
        }
        {
            // 锁屏期间键盘必须归锁屏窗口：`objects.focus` 是窗口策略，
            // `seat.focus` 才是按键投递目标。平时保持既有 seat 焦点语义
            // （点了谁，键给谁），不由合成器单方面改写。
            if objects.locked() {
                if let Some(o) = objects.focus_owner() {
                    seat.focus = Some(o);
                }
            } else if was_locked {
                // 刚解锁：锁窗已销毁，`focus` 还指着它（悬空）。把焦点交还
                // 给最上层的 toplevel，否则键盘投给一个不存在的窗口——
                // 用户看到的是"鼠标能动、打字没反应"。
                match objects.top_toplevel_focus() {
                    Some((owner, id)) => {
                        objects.set_focus(owner, id);
                        seat.focus = Some(owner);
                        println!("[compd] unlock focus owner={owner} id={id}");
                    }
                    None => println!("[compd] unlock: no toplevel to focus"),
                }
            }
            was_locked = objects.locked();
        }
        // 端口登记了 input-wake（见 main 开头的 port_setopt(3)）：键盘/指针
        // 一到内核就把本线程从 recv 里叫醒（recv 返回 EAGAIN），所以这里的
        // 超时只当"兜底心跳"，不再决定按键延迟。空闲时放到 16ms，省 CPU；
        // 有消息/输入时保持 1ms 让连续操作更跟手。
        let pops0 = POP_N.load(core::sync::atomic::Ordering::Relaxed);
        // 鼠标报表也算"活动"：只按消息/键盘判活的话，纯移动鼠标时这里会
        // 退避到 16ms——指针被锁在 ~60Hz 且每动一下最多等 16ms，手上一滑
        // 就是"不跟手"。鼠标一动就把超时打回 1ms。
        let reports0 = reports;
        let idle_to_ms = if idle >= 4 && !objects.has_pending() { 16 } else { 1 };
        let n = unsafe {
            api::port_recv_timeout(
                req,
                buf.as_mut_ptr(),
                buf.len(),
                capbuf.as_mut_ptr(),
                capbuf.len(),
                idle_to_ms,
            )
        };

        if n >= 0 {
            // 整段消息处理用一个**带标签的块**包住：块内原本用 `continue`
            // 跳过"这条消息不用处理"的路径会连带跳过下面的输入轮询——
            // 客户端一旦持续发消息（终端重绘/SYNC），键盘队列就永远没人取
            // （现场 head=26 / tail=62，comPd 明明在转）。改成 `break 'msg`，
            // 消息处理可以提前结束，但输入轮询每轮必跑。
            'msg: {
            // 这条消息的发送者。优先读内核盖在头里的 `sender`（端口开了
            // WIRE_SENDER，客户端伪造不了）；头里是 0 说明是没盖章的老路径，
            // 退回一次 SYS_PORT_PEER 保证语义不变。
            let total = n as usize;
            let hdr_sender = WireHdr::decode(&buf[..total]).map(|h| h.sender).unwrap_or(0);
            let mut peer_pid: u32 = hdr_sender;
            if peer_pid == 0 {
                unsafe { api::port_peer(req, &mut peer_pid) };
            }
            let target = clients.iter().find(|c| c.pid == peer_pid).map(|c| c.events);
            if let Some(hdr) = WireHdr::decode(&buf[..total]) {
                if hdr.is_event() {
                    break 'msg; // 客户端不该发事件位：忽略，不惩罚
                }
                let payload = &buf[HDR_LEN..HDR_LEN + hdr.len as usize];
                let caps = &capbuf[..hdr.capcnt as usize];

                if let Some(events) = target {
                    let done = objects.handle(peer_pid, &hdr, payload, caps, |op, obj, seq, body| {
                        send_to(events, op, obj, seq, body);
                    });
                    if done {
                        // 新顶层窗口直接拿键盘焦点：用户的第一个按键要发给
                        // 刚起来的应用，不能等他用鼠标点一下（HID 首报还会丢）。
                        if hdr.op == window::CREATE {
                            let role = if payload.len() >= 28 {
                                u32::from_le_bytes(payload[16..20].try_into().unwrap())
                            } else {
                                window::role::TOPLEVEL
                            };
                            if role == window::role::TOPLEVEL {
                                seat.focus = Some(peer_pid);
                                println!("[compd] focus owner={peer_pid} (new toplevel)");
                            }
                        }
                        break 'msg;
                    }
                }

                match hdr.op {
                    system::HELLO => {
                        if hdr.capcnt == 0 || capbuf[0] == 0 {
                            break 'msg;
                        }
                        let events = capbuf[0] as i64;
                        let id = next_id;
                        next_id += 1;
                        clients.push(Client { id, pid: peer_pid, events, pointer: 0, keys: 0, touch: 0 });

                        let mut body = Vec::new();
                        body.extend_from_slice(&EPOCH.to_le_bytes());
                        body.extend_from_slice(&id.to_le_bytes());
                        body.extend_from_slice(&0u32.to_le_bytes()); // features
                        body.extend_from_slice(&display::globals_body(GLOBALS));
                        send_to(events, display::EV_WELCOME, 0, hdr.seq, &body);
                    }

                    system::PING => {} // B7 保活：无应答，客户端只看 send 是否 EPIPE

                    // `svc:session` 发票：票只在 ACQUIRE 这一刻投一次，
                    // 票主 pid 记在对象表里（锁屏窗口的票判据见 objects）。
                    // 票不回收、不发给第二个进程——已经有票主就 EBUSY。
                    session::ACQUIRE => {
                        if objects.grant_ticket(peer_pid) {
                            let caps = [objects.ticket_cap() as u32];
                            let pid_le = peer_pid.to_le_bytes();
                            // 同一 pid 可以有两条连接（`svc:ui` + `svc:session`），
                            // 而端口只给得出 pid，分不清是哪一条发的请求。票投给
                            // 该 pid 的**所有**连接：客户端在哪条上等就在哪条上收，
                            // 多投的一份只是同 pid 的第二张票 clone（无害）。
                            let n = clients.iter().filter(|c| c.pid == peer_pid).count();
                            for c in clients.iter().filter(|c| c.pid == peer_pid) {
                                send_to_caps(c.events, session::EV_TICKET, 0, hdr.seq, &pid_le, &caps);
                            }
                            println!("[compd] session ticket -> pid={peer_pid} conns={n}");
                        } else {
                            let busy = err::EEXIST.to_le_bytes();
                            for c in clients.iter().filter(|c| c.pid == peer_pid) {
                                send_to(c.events, session::EV_TICKET_DENIED, 0, hdr.seq, &busy);
                            }
                            println!(
                                "[compd] session ticket denied pid={peer_pid} holder={:?}",
                                objects.ticket_pid()
                            );
                        }
                    }

                    session::RELEASE => {
                        objects.revoke_ticket(peer_pid);
                    }
                    // 指针形态声明（逐进程，载荷 `{shape:u32}`）。只有客户端换
                    // 形态时才发一条（平台侧自己去重），所以这里可以无脑打日志。
                    seat::SET_CURSOR => {
                        if payload.len() >= 4 {
                            let shape = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                            objects.set_cursor_shape(peer_pid, shape);
                            println!("[compd] cursor shape pid={peer_pid} shape={shape}");
                        }
                    }

                    // 指针 grab（§1.4）：`{flags, surface, x, y, w, h}`，矩形是
                    // 屏幕坐标，flags bit0 = confine。设置之后指针的 motion /
                    // button 只投给发送者（不管指针在哪个窗口上），松开所有键
                    // 时隐式结束，客户端也可以显式 `UNGRAB`。
                    seat::GRAB => {
                        let mut sid = 0u32;
                        let mut confine: Option<(u32, u32, u32, u32)> = None;
                        if payload.len() >= 8 {
                            let flags = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                            sid = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                            if flags & 1 != 0 && payload.len() >= 24 {
                                let cx = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                                let cy = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                                let cw = u32::from_le_bytes(payload[16..20].try_into().unwrap());
                                let ch = u32::from_le_bytes(payload[20..24].try_into().unwrap());
                                if cw > 0 && ch > 0 {
                                    confine = Some((cx, cy, cw, ch));
                                }
                            }
                        }
                        // surface 归属：指定的必须真是自己的；0 或不存在就取
                        // 该进程名下 z 最高的那块（局部坐标按它的原点算）。
                        let target = if sid != 0 {
                            objects.surface_rect(peer_pid, sid).map(|r| (sid, r))
                        } else {
                            None
                        }
                        .or_else(|| objects.top_surface_of(peer_pid));
                        let Some((sid, rect)) = target else { break 'msg };
                        let (sw, sh) = objects.size();
                        seat.grab = Some(Grab {
                            owner: peer_pid,
                            surface: sid,
                            origin: (rect.0, rect.1),
                            confine,
                        });
                        // 抓取瞬间就把指针夹进限制区：按下点可能已经在边上，
                        // 不夹的话第一次 motion 会先跳出去一格。
                        if let Some((cx, cy, cw, ch)) = confine {
                            seat.x = seat.x.clamp(cx, (cx + cw - 1).min(sw.saturating_sub(1)));
                            seat.y = seat.y.clamp(cy, (cy + ch - 1).min(sh.saturating_sub(1)));
                            objects.cursor_set(seat.x, seat.y);
                        }
                        // 立刻投一条 motion：客户端通常靠它确认"抓到了"
                        pointer_sync(&mut seat, &clients, &objects);
                        println!(
                            "[compd] grab owner={peer_pid} surface={sid} origin=({},{}) confine={:?} at=({},{})",
                            rect.0, rect.1, confine, seat.x, seat.y
                        );
                    }

                    seat::KEY_GRAB => {
                        let flags = if payload.len() >= 4 {
                            u32::from_le_bytes(payload[0..4].try_into().unwrap())
                        } else {
                            0
                        };
                        seat.key_grab = Some((peer_pid, flags));
                        println!(
                            "[compd] key grab owner={peer_pid} exclusive={}",
                            flags & 1
                        );
                    }
                    seat::KEY_UNGRAB => {
                        if matches!(seat.key_grab, Some((o, _)) if o == peer_pid) {
                            seat.key_grab = None;
                            println!("[compd] key release owner={peer_pid}");
                        }
                    }

                    data::START_DRAG => {
                        if payload.len() >= 4 {
                            let n = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
                            if payload.len() >= 4 + n && n > 0 {
                                let text = payload[4..4 + n].to_vec();
                                seat.drag = Some((peer_pid, text));
                                println!("[compd] dnd start owner={peer_pid} bytes={n}");
                                // 起拖当场就算一次落点：拖起来以后指针通常不动，
                                // 只靠 motion 更新的话"悬停提示"要等到松手才发出去
                                // （真机实测：整个按住期间落点应用一帧都没收到）。
                                dnd_update(&mut seat, &clients, &mut objects, 1);
                            }
                        }
                    }

                    clip::SET => {
                        // 载荷就是 utf8 字节（见 `proto::clip::SET`）。留一份
                        // 副本即可：`GET` 由服务端回，不存在"源进程退出后失效"。
                        clipboard = payload.to_vec();
                        println!("[compd] clipboard set by {peer_pid} bytes={}", clipboard.len());
                    }

                    clip::GET => {
                        if let Some(events) = target {
                            let mut body = Vec::with_capacity(4 + clipboard.len());
                            body.extend_from_slice(&(clipboard.len() as u32).to_le_bytes());
                            body.extend_from_slice(&clipboard);
                            send_to(events, clip::EV_DATA, hdr.object, hdr.seq, &body);
                        }
                    }

                    seat::UNGRAB => {
                        if matches!(seat.grab, Some(g) if g.owner == peer_pid) {
                            seat.grab = None;
                            seat.hover = None;
                            println!("[compd] grab release (explicit) owner={peer_pid}");
                        }
                    }

                    display::GET_GLOBALS => {
                        if let Some(events) = target {
                            let body = display::globals_body(GLOBALS);
                            send_to(events, display::EV_GLOBALS, 0, hdr.seq, &body);
                        }
                    }

                    // 输出信息（§4.1）：尺寸 + scale。客户端 CAS 在拿到它之前
                    // 只能按 1× 排版，拿到之后重排一次并把窗口像素缓冲换成
                    // `w*scale`（像素由客户端自己决定，合成器只报数）。
                    output::INFO => {
                        if let Some(events) = target {
                            let (sw, sh) = objects.screen_size();
                            let body = output::info_body(sw, sh, objects.output_scale());
                            send_to(events, output::EV_CHANGED, 0, hdr.seq, &body);
                        }
                    }

                    seat::GET_POINTER | seat::GET_KEYBOARD | seat::GET_TOUCH => {
                        if hdr.capcnt == 0 || capbuf[0] == 0 {
                            break 'msg;
                        }
                        let cap = capbuf[0] as i64;
                        // seat 注册没有应答：事件端口一登记就生效。客户端想确认
                        // 就等第一条 EV_POINTER_ENTER / EV_KEYBOARD_ENTER / EV_TOUCH_DOWN。
                        if let Some(c) = clients.iter_mut().find(|c| c.pid == peer_pid) {
                            if hdr.op == seat::GET_POINTER {
                                c.pointer = cap;
                            } else if hdr.op == seat::GET_TOUCH {
                                c.touch = cap;
                            } else {
                                c.keys = cap;
                                // 还没有任何焦点时，把键盘先给这个会话宿主：
                                // 桌面要能收第一下按键，不能等用户先点一下窗口。
                                if seat.focus.is_none() {
                                    seat.focus = Some(peer_pid);
                                }
                            }
                            println!(
                                "[compd] seat {} registered for pid={peer_pid}",
                                match hdr.op {
                                    seat::GET_POINTER => "pointer",
                                    seat::GET_TOUCH => "touch",
                                    _ => "keyboard",
                                }
                            );
                        }
                    }

                    // W-b：会话外壳（拥有 panel 窗口的客户端）按 id 激活窗口。
                    // 权限判定在 objects 里（必须拥有 role=panel），这里只负责
                    // 把结果投给**目标**客户端——回复闭包只到发送者，跨客户端
                    // 的通知必须走 clients 表。
                    window::SET_WORKSPACE => {
                        if payload.len() >= 4 {
                            let index = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                            // 同 ACTIVATE：只有外壳（拥有 panel 窗口的客户端）
                            // 能切桌面，普通应用不行。
                            if objects.shell_owns_panel(peer_pid) {
                                if index != objects.workspace() {
                                    match objects.switch_workspace(index) {
                                        Some((owner, body, old)) => {
                                            if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                                                send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                                            }
                                            if let Some((o, ob)) = old {
                                                if let Some(c) = clients.iter().find(|c| c.pid == o) {
                                                    send_to(c.events, window::EV_CONFIGURE, 0, 0, &ob);
                                                }
                                            }
                                            seat.focus = Some(owner);
                                        }
                                        None => seat.focus = None,
                                    }
                                    // 所有外壳都点亮当前桌面（热键切换也走这条）
                                    broadcast_workspace(&clients, &objects, index);
                                }
                            }
                        }
                    }

                    window::MOVE_TO_WORKSPACE => {
                        // 客户端把自己的窗口挪到别的桌面（§6.26）。只认自己的：
                        // 窗口 id 是全局的，属主对不上就当没这扇窗（静默，不回错）。
                        if payload.len() >= 4 {
                            let index = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                            if objects.owner_of_window(hdr.object) == Some(peer_pid) {
                                if objects.move_to_workspace(peer_pid, hdr.object, index).is_some() {
                                    // 焦点可能被交出去（挪走的正好是焦点窗）
                                    seat.focus = objects.focus_owner();
                                    broadcast_workspace(&clients, &objects, objects.workspace());
                                }
                            }
                        }
                    }

                    window::ACTIVATE => {
                        if payload.len() >= 8 {
                            let t_owner = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                            let t_id = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                            match objects.shell_activate(peer_pid, (t_owner, t_id)) {
                                Some((owner, body)) => {
                                    if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                                        send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                                    }
                                    println!("[compd] activate owner={owner} id={t_id}");
                                    // 栈/焦点变了：把最新窗口列表直接回给发起
                                    // ACTIVATE 的外壳（面板据此重画槽位高亮）。
                                    // 用请求-应答语义而不是全局广播，不需要记住
                                    // "谁是外壳"，也不会给别的客户端乱推事件。
                                    let lb = objects.list_body();
                                    if let Some(events) = target {
                                        send_to(events, window::EV_WINDOW_LIST, 0, hdr.seq, &lb);
                                    }
                                }
                                None => {
                                    let mut body = Vec::new();
                                    body.extend_from_slice(&err::EPERM.to_le_bytes());
                                    body.extend_from_slice(&hdr.op.to_le_bytes());
                                    if let Some(events) = target {
                                        send_to(events, display::EV_ERROR, hdr.object, hdr.seq, &body);
                                    }
                                }
                            }
                        }
                    }

                    display::GET_VERSION => {
                        if let Some(events) = target {
                            let mut body = Vec::new();
                            body.extend_from_slice(&ABI_VERSION.to_le_bytes());
                            body.extend_from_slice(&0u32.to_le_bytes());
                            send_to(events, display::EV_VERSION, 0, hdr.seq, &body);
                        }
                    }

                    display::SYNC => {
                        if let Some(events) = target {
                            send_to(events, display::EV_SYNC_DONE, 0, hdr.seq, payload);
                        }
                    }

                    // 全局快捷键（§11.7）：客户端说"这个键先给我"。载荷
                    // `{mods:u8, code:u32}`，语义见 `proto::system::HOTKEY_REGISTER`。
                    system::HOTKEY_REGISTER | system::HOTKEY_UNREGISTER => {
                        let register = hdr.op == system::HOTKEY_REGISTER;
                        let mut status = 0u32;
                        if payload.len() < 5 {
                            status = err::EINVAL;
                        } else {
                            let mods = payload[0];
                            let code = u32::from_le_bytes(payload[1..5].try_into().unwrap());
                            if mods == 0 || mods & !system::HK_ALT != 0 || code > 0xFF {
                                // 非 Alt 修饰键在这条通路上分不出来（协议注释），
                                // 明确拒绝比"注册成功但永远不触发"好。
                                status = err::EINVAL;
                            } else if code as u8 == 0x1B {
                                // Esc 是 Alt 前缀的引导字节，注册它没有意义。
                                status = err::EINVAL;
                            } else if register {
                                let dup = hotkeys
                                    .iter()
                                    .any(|h| h.mods == mods && h.code == code as u8);
                                let mine =
                                    hotkeys.iter().filter(|h| h.owner == peer_pid).count();
                                if dup {
                                    status = err::EEXIST;
                                } else if mine >= HOTKEY_MAX_PER_PID || hotkeys.len() >= HOTKEY_MAX
                                {
                                    status = err::ENOMEM;
                                } else {
                                    hotkeys.push(Hotkey {
                                        owner: peer_pid,
                                        mods,
                                        code: code as u8,
                                        object: hdr.object,
                                    });
                                    println!(
                                        "[compd] hotkey register pid={peer_pid} alt+0x{code:02x} object={} n={}",
                                        hdr.object,
                                        hotkeys.len()
                                    );
                                }
                            } else {
                                let before = hotkeys.len();
                                hotkeys.retain(|h| {
                                    !(h.owner == peer_pid && h.mods == mods && h.code == code as u8)
                                });
                                if hotkeys.len() == before {
                                    status = err::EINVAL;
                                } else {
                                    println!(
                                        "[compd] hotkey unregister pid={peer_pid} alt+0x{code:02x}"
                                    );
                                }
                            }
                        }
                        if let Some(events) = target {
                            let body = status.to_le_bytes();
                            send_to(events, system::EV_HOTKEY_ACK, hdr.object, hdr.seq, &body);
                        }
                    }

                    system::GOODBYE => {
                        if let Some(i) = clients.iter().position(|c| c.pid == peer_pid) {
                            let c = clients.remove(i);
                            unsafe { api::cap_close(c.events) };
                            if c.pointer > 0 {
                                unsafe { api::cap_close(c.pointer) };
                            }
                            if c.keys > 0 {
                                unsafe { api::cap_close(c.keys) };
                            }
                            if c.touch > 0 {
                                unsafe { api::cap_close(c.touch) };
                            }
                        }
                        // 焦点客户端退出了：键不能再投给死端口。
                        if seat.focus == Some(peer_pid) {
                            seat.focus = None;
                        }
                        // 全局热键归注册者所有，它一走就得摘掉，否则那个键
                        // 会被一个不存在的进程永久吞掉（按了没反应）。
                        {
                            let before = hotkeys.len();
                            hotkeys.retain(|h| h.owner != peer_pid);
                            let gone = before - hotkeys.len();
                            if gone > 0 {
                                println!("[compd] hotkey drop pid={peer_pid} n={gone}");
                            }
                        }
                        // grab 持有者退出：指针立刻还回去，否则鼠标就成了
                        // "谁也收不到"的状态（同 Win32 客户端退出时系统
                        // 自动 ReleaseCapture）。
                        if matches!(seat.grab, Some(g) if g.owner == peer_pid) {
                            seat.grab = None;
                            seat.hover = None;
                            println!("[compd] grab release (owner exit) pid={peer_pid}");
                        }
                        // 键盘 grab 同理：持有者一走，按键回到焦点投递
                        if matches!(seat.key_grab, Some((o, _)) if o == peer_pid) {
                            seat.key_grab = None;
                            println!("[compd] key release (owner exit) pid={peer_pid}");
                        }
                        // 名下的窗口/surface/buffer 一起摘掉，并把那块画面
                        // 重合成桌面底色——否则进程都走了，窗口还钉在屏上。
                        objects.drop_owner(peer_pid);
                        // 持票进程整个退出（或会话端口断开）：票跟着作废，
                        // 否则下一个 sessiond 永远拿不到票（EBUSY）。
                        objects.revoke_ticket(peer_pid);
                    }

                    _ => {
                        let mut body = Vec::new();
                        body.extend_from_slice(&err::EPROTONOSUPPORT.to_le_bytes());
                        body.extend_from_slice(&hdr.op.to_le_bytes());
                        if let Some(events) = target {
                            send_to(events, display::EV_ERROR, hdr.object, hdr.seq, &body);
                        }
                    }
                }
            }
            } // 'msg
        }

        // ===== 输入轮询（每个循环都跑，与消息到达无关） =====
        // 键盘队列**不能**被显示尺寸门控：一旦 `size()` 因为客户端 surface
        // 变更而给出 0，整个输入面（指针 + 键盘）会一起停摆——2016 观察到的
        // "终端起来后鼠标键盘全哑"就是 `head=26 / tail=62`（内核队里有键、
        // compd 从不取）。尺寸只决定指针坐标换算，逻辑上不该影响键盘。
        let (sw, sh) = objects.size();
        let scale_ok = sw > 0 && sh > 0;
        {
            // 服务启动时 usbdrv 可能还没把 "usbmouse" 注册出来：懒重试。
            if mouse.is_none() {
                attach_tries += 1;
                if attach_tries % 32 == 0 {
                    mouse = MouseRing::attach();
                }
            }
            if let Some(m) = mouse.as_mut() {
                while let Some((ax, ay, btns, dz, rel)) = m.next() {
                    reports += 1;
                    if !scale_ok {
                        // 没有有效显示尺寸：把环排空但不动指针状态。
                        continue;
                    }
                    if reports <= 2 {
                        println!("[compd] mouse report {reports}: ({ax},{ay}) btn={btns} rel={rel}");
                    }
                    // 两种设备共用一套指针状态，只差"增量还是绝对"这一步：
                    // boot 鼠标给 i8 增量，直接累加 + clamp（Windows/macOS
                    // 的指针栈也是这个语义，加速曲线属于上层策略）；
                    // tablet 给 0..0x7FFF 的绝对值，按屏幕尺寸映射。
                    let (x, y) = if rel {
                        let dx = (ax as u8 as i8) as i32;
                        let dy = (ay as u8 as i8) as i32;
                        (
                            (seat.x as i32 + dx).clamp(0, sw as i32 - 1) as u32,
                            (seat.y as i32 + dy).clamp(0, sh as i32 - 1) as u32,
                        )
                    } else {
                        let x = (ax as u32 * sw / MOUSE_MAX).min(sw - 1);
                        let y = (ay as u32 * sh / MOUSE_MAX).min(sh - 1);
                        (x, y)
                    };
                    // grab 的 confine（ClipCursor 等价）：指针位置夹进客户端
                    // 给的矩形，用户继续推鼠标也推不出正文区——拖选区/拖滚动条
                    // 时列号行号不会因为指针跑出去而乱掉。
                    let (mut x, mut y) = (x, y);
                    if let Some((cx, cy, cw, ch)) = seat.grab.and_then(|g| g.confine) {
                        let nx = x.clamp(cx, (cx + cw - 1).min(sw - 1));
                        let ny = y.clamp(cy, (cy + ch - 1).min(sh - 1));
                        if nx != x || ny != y {
                            clamp_n += 1;
                            if clamp_n <= 3 || clamp_n % 64 == 0 {
                                println!("[compd] confine clamp ({x},{y}) -> ({nx},{ny}) n={clamp_n}");
                            }
                            x = nx;
                            y = ny;
                        }
                    }
                    seat.x = x;
                    seat.y = y;
                    // 只记位置；整轮排空后才呈现（见循环后的 flush）。
                    objects.cursor_set(x, y);
                    // W-a：拖动中由 compd 本地改几何（跟手），不把 motion 灌给客户端。
                    // grab 期间窗口拖动必须让位：指针已经被客户端拿走，点窗口外面
                    // 不该再抬升/拖动别人的窗。
                    let dragging = if seat.grab.is_some() {
                        false
                    } else {
                        objects.pointer_motion(x, y)
                    };
                    if !dragging {
                        pointer_sync(&mut seat, &clients, &objects);
                    }
                    // 缩放跟手（§6.19）：拖动边框期间把新尺寸当场告诉客户端，
                    // 否则只有外框在变、内容要等松手才重排。
                    if let Some((owner, body)) = objects.take_live_conf() {
                        if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                            send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                        }
                    }
                    // 拖放悬停：**纯移动也要更新落点**。`dnd_update` 原来只在
                    // "按键状态变了"时调，于是拖起来之后移动的那几笔 motion
                    // 全被丢掉，落点应用要等松手那一刻才收到第一条
                    // `EV_DRAG_OVER`（真机实测提示带永远不出现）。
                    if seat.drag.is_some() {
                        let btns_now = seat.buttons;
                        dnd_update(&mut seat, &clients, &mut objects, btns_now);
                    }
                    // 滚轮 → seat::EV_POINTER_AXIS（Wayland 的 wl_pointer.axis：
                    // axis=0 竖直、1 水平；载荷 axis/值/surface id，单位是"行"）。
                    // 内核 hidmouse 报表第 5 字节本来就是 dz，以前这里丢掉了。
                    if dz != 0 {
                        if let Some((owner, sid, _lx, _ly)) = objects.hit(seat.x, seat.y) {
                            if let Some(c) = client_by_pid(&clients, Some(owner)) {
                                let mut body = Vec::new();
                                body.extend_from_slice(&0u32.to_le_bytes());
                                body.extend_from_slice(&(dz as i32 * 3).to_le_bytes());
                                body.extend_from_slice(&sid.to_le_bytes());
                                send_to(c.pointer, seat::EV_POINTER_AXIS, 0, 0, &body);
                                if axis_log < 8 {
                                    axis_log += 1;
                                    println!("[compd] axis dz={dz} surface={sid}");
                                }
                            }
                        }
                    }
                        let changed = seat.buttons ^ btns;
                    if changed != 0 {
                        let prev = seat.buttons;
                        seat.buttons = btns;
                        if btns & changed != 0 {
                            // grab 期间客户端已经把指针拿走：点哪儿都不抬窗、
                            // 不聚焦、不开拖动（同 Win32 `SetCapture` 的语义）。
                            if seat.grab.is_none() {
                                // 按下：先判拖动区（标题栏/边框/关闭），再走 B4 的
                                // 「抬升 + 聚焦」。关闭按钮只发 EV_CLOSE_REQUEST。
                                match objects.pointer_press(x, y, now_ms()) {
                                objects::PressOutcome::Close { owner } => {
                                    if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                                        send_to(c.events, window::EV_CLOSE_REQUEST, 0, 0, &[]);
                                    }
                                    println!("[compd] close-request owner={owner}");
                                }
                                objects::PressOutcome::Minimize { owner, id } => {
                                    // 标题栏的最小化按钮：收起来，再把新的 state 回给客户端
                                    if let Some((o, body)) = objects.minimize_window(owner, id) {
                                        if let Some(c) = clients.iter().find(|c| c.pid == o) {
                                            send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                                        }
                                    }
                                }
                                objects::PressOutcome::Focus { new, old } => {
                                    if let Some((o, body)) = new {
                                        if let Some(c) = clients.iter().find(|c| c.pid == o) {
                                            send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                                        }
                                    }
                                    if let Some((o, ob)) = old {
                                        if let Some(c) = clients.iter().find(|c| c.pid == o) {
                                            send_to(c.events, window::EV_CONFIGURE, 0, 0, &ob);
                                        }
                                    }
                                }
                            }
                            }
                        } else if seat.grab.is_none() {
                            // 松手：拖动结束，最终几何一条 EV_CONFIGURE 交给客户端。
                            if let Some((owner, body, kind, rect)) = objects.pointer_release(x, y) {
                                if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                                    send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                                }
                                println!(
                                    "[compd] drag kind={:?} owner={owner} x={} y={} w={} h={}",
                                    kind, rect.0, rect.1, rect.2, rect.3
                                );
                            }
                        }
                        if seat.grab.is_none() {
                            let owner = objects.focus_owner_at(x, y);
                            if let Some(o) = owner {
                                seat.focus = Some(o);
                                println!("[compd] focus owner={o} at ({x},{y})");
                            }
                        }
                        pointer_buttons(&seat, &clients, &objects, prev, btns);
                        // 拖放（§6.13）：拖动中按命中画落点框，松手派发落点。
                        dnd_update(&mut seat, &clients, &mut objects, btns);
                        // 触摸合成：按下 → DOWN、抬起 → UP。没有真触摸设备，
                        // 单指流由指针按钮驱动；只投给注册了 GET_TOUCH 的 owner。
                        if btns & changed != 0 {
                            touch_sync(&mut seat, &clients, &objects, TouchPhase::Down);
                        } else {
                            touch_sync(&mut seat, &clients, &objects, TouchPhase::Up);
                        }
                        // 隐式 grab 结束（同 Win32：所有键松开就还指针）。
                        // 指针可能停在窗口外，`hover` 作废，让下一次
                        // `pointer_sync` 重新算 enter/leave。
                        if btns == 0 && seat.grab.is_some() {
                            seat.grab = None;
                            seat.hover = None;
                            println!("[compd] grab release (implicit)");
                            pointer_sync(&mut seat, &clients, &objects);
                        }
                    }
                }
                // 一轮排空结束：拖动几何与指针位移各呈现一次。
                // 顺序是先窗口（内容变了光标下面那块也要跟着重画）再指针，
                // 免得指针先画完又被窗口重合成盖掉。
                objects.drag_flush();
                objects.cursor_flush();
            }
            // 键盘：**内核已解码的字节**（761，与 tty 读的 UTF-8 环同一份
            // 解码结果）。用户态不再解码 scancode，也不再维护第二张键位表：
            // 之前 GUI 自己解码，方向键/Tab 补齐就是在那里和 TTY 分叉的。
            KPASS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            {
                // 系统快捷键（Alt+Tab、Alt+1..4）只在**没有独占键盘 grab** 时
                // 生效：客户端要的是原始键流，合成器就不许吞（同 Win32 的
                // 低层键盘钩子独占档）。
                //
                // 锁定期间也不生效（0013 §5.4）：Alt+1..4 会在锁屏底下改桌面，
                // Alt+Tab 会让用户以为自己已经回到了会话。
                let locked_now = objects.locked();
                let sys_keys = !locked_now && !matches!(seat.key_grab, Some((_, f)) if f & 1 != 0);
                // 按键的投递目标：grab 优先于焦点（§2.3）。
                let key_pid = seat.key_grab.map(|(o, _)| o).or(seat.focus);
                let mut batch: Vec<u8> = Vec::with_capacity(32);
                loop {
                    let raw = unsafe { api::input_byte_pop() };
                    if raw < 0 {
                        break;
                    }
                    POP_N.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    let b = raw as u8;
                    if b == 0x1B {
                        // 可能是单独的 Esc，也可能是 Alt 前缀（Alt+Tab = ESC TAB）。
                        // 挂起一个字节，等同一批的下一个字节决定。
                        if let Some((prev, _)) = esc_pend.take() {
                            batch.push(prev);
                        }
                        esc_pend = Some((b, now_ms()));
                        continue;
                    }
                    if locked_now && esc_pend.is_some() {
                        // 锁定期间 Alt 组合既不生效，也不能作为"斜杠序列"
                        // 漏进密码框（ESC 前缀被丢掉，后面的字节一并吞）。
                        // 单独 Esc 不受影响：它在批次末尾按 20ms 超时单独发。
                        esc_pend = None;
                        continue;
                    }
                    if sys_keys && esc_pend.is_some() {
                        // Alt+字节 → 系统快捷键表（Alt+Tab 切焦点、Alt+1..4 切桌面）。
                        if let Some(act) = sys_action(b) {
                            esc_pend = None;
                            run_sys_action(act, &mut seat, &clients, &mut objects);
                            continue;
                        }
                        // 系统表没命中，再看客户端注册的全局键（§11.7）。
                        // 命中就吞掉：这一下不再投给焦点窗口，改为通知注册者。
                        if let Some((owner, object)) = hotkey_hit(&hotkeys, b) {
                            esc_pend = None;
                            println!("[compd] hotkey fired owner={owner} alt+0x{b:02x} object={object}");
                            if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                                let mut hb_body = Vec::with_capacity(5);
                                hb_body.push(system::HK_ALT);
                                hb_body.extend_from_slice(&(b as u32).to_le_bytes());
                                send_to(c.events, system::EV_HOTKEY_FIRED, object, 0, &hb_body);
                            }
                            continue;
                        }
                    }
                    if let Some((prev, _)) = esc_pend.take() {
                        batch.push(prev);
                    }
                    batch.push(b);
                    if batch.len() >= 32 {
                        break;
                    }
                }
                // 单独 Esc：20ms 内没有后续字节就当一个 Esc 键发下去，
                // 不能被 Alt 前缀逻辑永久扣住。
                if let Some((prev, t)) = esc_pend {
                    if now_ms().saturating_sub(t) >= 20 {
                        batch.push(prev);
                        esc_pend = None;
                    }
                }
                if !batch.is_empty() {
                    // 诊断（§6.27）：非 ASCII 字节是 UTF-8 多字节布局的证据，
                    // 排查时一眼就能看出"到底到没到 compd"。
                    for &bb in &batch {
                        if bb >= 0x80 {
                            println!("[compd] keybyte {bb:02x} -> pid={key_pid:?}");
                        }
                    }
                    let mut body = Vec::with_capacity(4 + batch.len());
                    body.extend_from_slice(&(batch.len() as u32).to_le_bytes());
                    body.extend_from_slice(&batch);
                    let _ = batch;
                    if let Some(c) = client_by_pid(&clients, key_pid) {
                        send_to(c.keys, seat::EV_KEYBOARD_KEY, 0, 0, &body);
                    }
                }
            }
        }
        // 有消息、有键盘字节、或收到了鼠标报表 = 活动，退避归零；
        // 否则累计空闲圈数。
        let active = n >= 0
            || POP_N.load(core::sync::atomic::Ordering::Relaxed) != pops0
            || reports != reports0;
        idle = if active { 0 } else { idle.saturating_add(1) };
        // 只有活动才可能改窗口列表（生灭/几何/焦点/栈序全由消息与指针驱动）。
        // 纯空闲轮不重算，省掉一次 alloc + JSON 比较。
        if active {
            list_dirty = true;
        }
    }
}

/// 单调时间（毫秒）：双击判定与拖动日志用。
fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if ts.tv_sec < 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

/// 单调时间（纳秒）：帧点对齐用（ms 分辨率对 16.7ms 的周期太粗，
/// 相位会被量化到 1ms 台阶上）。
pub fn now_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if ts.tv_sec < 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// 指针移动：维护 enter/leave，并把 motion 投给 hover 的客户端。
fn pointer_sync(seat: &mut Seat, clients: &[Client], objects: &objects::Objects) {
    // grab 期间事件只投给 grab owner：局部坐标按抓取 surface 的原点算
    // （指针这时可能已经跑到窗口外面，`hit()` 什么都命中不到）。
    let hit = match seat.grab {
        Some(g) => Some((
            g.owner,
            g.surface,
            (seat.x as i64 - g.origin.0 as i64).max(0) as u32,
            (seat.y as i64 - g.origin.1 as i64).max(0) as u32,
        )),
        None => objects.hit(seat.x, seat.y),
    };
    let owner = hit.map(|(o, _, _, _)| o);
    if owner != seat.hover {
        if let Some(old) = seat.hover {
            if let Some(c) = client_by_pid(clients, Some(old)) {
                send_to(c.pointer, seat::EV_POINTER_LEAVE, 0, 0, &[]);
            }
        }
        seat.hover = owner;
        if let Some((_, sid, lx, ly)) = hit {
            if let Some(c) = client_by_pid(clients, owner) {
                let mut body = Vec::new();
                body.extend_from_slice(&lx.to_le_bytes());
                body.extend_from_slice(&ly.to_le_bytes());
                // 追加 surface id：一个进程多窗口（dock + 顶部 panel）时，
                // 客户端要能把事件分给指针所在的那个窗口。
                body.extend_from_slice(&sid.to_le_bytes());
                send_to(c.pointer, seat::EV_POINTER_ENTER, 0, 0, &body);
            }
        }
    }
    // 同一次指针位置只投一次 motion：主循环每轮都调本函数，不做去重就是
    // 把"原地不动"当成持续移动，客户端每个循环都被唤醒一次（GUI 下的
    // 输入延迟就是这么被堆出来的）。
    if seat.sent_motion != Some((seat.x, seat.y)) {
        // 节流：50 Hz 上限。指针本身的显示不走这条路径（compd 自己贴光标），
        // 所以节流不影响"光标跟手"，只降低客户端 hover 重排的频率。
        let t = now_ms();
        if t.saturating_sub(seat.motion_ms) < 20 {
            return;
        }
        seat.motion_ms = t;
        seat.sent_motion = Some((seat.x, seat.y));
        if let Some((_, sid, lx, ly)) = hit {
            if let Some(c) = client_by_pid(clients, owner) {
                let mut body = Vec::new();
                body.extend_from_slice(&lx.to_le_bytes());
                body.extend_from_slice(&ly.to_le_bytes());
                body.extend_from_slice(&sid.to_le_bytes());
                send_to(c.pointer, seat::EV_POINTER_MOTION, 0, 0, &body);
            }
        }
    }
    // 按住不动时不发，按住移动才补一条单指 MOTION。
    if seat.buttons != 0 {
        touch_sync(seat, clients, objects, TouchPhase::Motion);
    }
}

/// 按键变化：把每个 bit 变化拆成独立事件投给 hover 的客户端。
fn pointer_buttons(seat: &Seat, clients: &[Client], objects: &objects::Objects, prev: u8, now: u8) {
    let h = match seat.grab {
        Some(g) => Some((
            g.owner,
            g.surface,
            (seat.x as i64 - g.origin.0 as i64).max(0) as u32,
            (seat.y as i64 - g.origin.1 as i64).max(0) as u32,
        )),
        None => objects.hit(seat.x, seat.y),
    };
    let Some((owner, sid, lx, ly)) = h else { return };
    let Some(c) = client_by_pid(clients, Some(owner)) else { return };
    for (bit, code) in [(0u8, 1u32), (1, 2), (2, 3)] {
        let was = prev & (1 << bit) != 0;
        let is = now & (1 << bit) != 0;
        if was == is {
            continue;
        }
        let mut body = Vec::new();
        body.extend_from_slice(&code.to_le_bytes());
        body.extend_from_slice(&(is as u32).to_le_bytes());
        body.extend_from_slice(&lx.to_le_bytes());
        body.extend_from_slice(&ly.to_le_bytes());
        // W-b：带上 surface id，外壳才能分清"点在任务栏"还是"点在主窗口
        // 同一坐标"。老客户端按前 16 字节解析，追加字不影响。
        body.extend_from_slice(&sid.to_le_bytes());
        send_to(c.pointer, seat::EV_POINTER_BUTTON, 0, 0, &body);
    }
}

/// 系统级快捷键（合成器独占）。表驱动，**不是 if 链**：新增一条只加一行。
///
/// 为什么必须由 compd 处理：这些动作要的是"全部窗口的 z 序 / 焦点 / 桌面
/// 归属"，只有合成器手里有这份全量状态；普通按键仍然原样投给焦点客户端。
#[derive(Clone, Copy)]
enum SysAction {
    /// Alt+Tab：焦点轮转到下一扇顶层窗。
    FocusNext,
    /// Alt+1..4：切到第 N 个虚拟桌面。
    SwitchWorkspace(u32),
    /// Alt+V：呈现路径 A/B（VK ↔ CPU 兜底，§4.4 的验收开关）。
    TogglePresent,
    /// Alt+0：输出缩放循环 100% → 125% → 150%（§4.1 的现场验收）。
    CycleScale,
    /// Alt+F：焦点窗口全屏/还原（§4.3 直扫的入口）。
    ToggleFullscreen,
    /// Alt+M：把焦点窗口挪到下一个虚拟桌面（§6.26 的现场入口，不回弹）。
    MoveToNextWorkspace,
}

const SYS_KEYS: &[(u8, SysAction)] = &[
    (0x09, SysAction::FocusNext),
    (b'1', SysAction::SwitchWorkspace(0)),
    (b'2', SysAction::SwitchWorkspace(1)),
    (b'3', SysAction::SwitchWorkspace(2)),
    (b'4', SysAction::SwitchWorkspace(3)),
    (b'v', SysAction::TogglePresent),
    (b'0', SysAction::CycleScale),
    (b'f', SysAction::ToggleFullscreen),
    (b'm', SysAction::MoveToNextWorkspace),
];

/// 查表：这个字节是不是一条系统快捷键（Alt 前缀由调用方判）。
fn sys_action(byte: u8) -> Option<SysAction> {
    SYS_KEYS.iter().find(|(b, _)| *b == byte).map(|(_, a)| *a)
}

/// 执行一条系统快捷键。
fn run_sys_action(
    act: SysAction,
    seat: &mut Seat,
    clients: &[Client],
    objects: &mut objects::Objects,
) {
    match act {
        SysAction::FocusNext => {
            if let Some((owner, body, old)) = objects.focus_next() {
                if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                    send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                }
                if let Some((o, ob)) = old {
                    if let Some(c) = clients.iter().find(|c| c.pid == o) {
                        send_to(c.events, window::EV_CONFIGURE, 0, 0, &ob);
                    }
                }
                println!("[compd] alttab owner={owner}");
            }
        }
        SysAction::SwitchWorkspace(ws) => {
            if ws == objects.workspace() {
                return;
            }
            match objects.switch_workspace(ws) {
                Some((owner, body, old)) => {
                    if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                        send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                    }
                    if let Some((o, ob)) = old {
                        if let Some(c) = clients.iter().find(|c| c.pid == o) {
                            send_to(c.events, window::EV_CONFIGURE, 0, 0, &ob);
                        }
                    }
                    seat.focus = Some(owner);
                }
                // 新桌面上一扇窗都没有：焦点交空，按键丢掉
                None => seat.focus = None,
            }
            broadcast_workspace(clients, objects, ws);
        }
        SysAction::TogglePresent => {
            let sw = objects.toggle_present();
            println!("[compd] present={}", if sw { "sw" } else { "vk" });
        }
        SysAction::CycleScale => {
            let cur = objects.output_scale();
            let next = match cur {
                1000 => 1250,
                1250 => 1500,
                _ => 1000,
            };
            let v = objects.set_scale_milli(next);
            // 广播给所有客户端：客户端按新 scale 重排（像素缓冲尺寸不变，
            // 逻辑坐标 = 物理 / scale，所以"同一扇窗内容整体放大"）。
            let (sw, sh) = objects.screen_size();
            let body = output::info_body(sw, sh, v);
            for c in clients {
                send_to(c.events, output::EV_CHANGED, 0, 0, &body);
            }
            println!("[compd] scale={}‰", v);
        }
        SysAction::ToggleFullscreen => {
            if let Some((owner, body)) = objects.toggle_fullscreen() {
                if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                    send_to(c.events, window::EV_CONFIGURE, 0, 0, &body);
                }
                println!("[compd] fullscreen toggled owner={owner}");
            }
        }
        SysAction::MoveToNextWorkspace => {
            // 主语是"键盘焦点所在的窗口"：`seat.focus` 是真正收键盘的 pid，
            // `objects.focus` 是 (owner,id)；刚建窗的时序里后者可能还没落，
            // 所以两条都试，先按 pid 找该客户端在当前桌面上的顶层窗。
            let target = objects
                .focused_window()
                .or_else(|| seat.focus.and_then(|p| objects.top_window_of(p)));
            println!(
                "[compd] alt+m seat_focus={:?} obj_focus={:?} target={:?}",
                seat.focus,
                objects.focused_window(),
                target
            );
            let Some((owner, id)) = target else {
                return;
            };
            let to = (objects.workspace() + 1) % 4;
            if objects.move_to_workspace(owner, id, to).is_some() {
                seat.focus = objects.focus_owner();
                // 外壳收到 EV_WORKSPACE 会重查窗口列表，焦点位随列表一起刷新
                broadcast_workspace(clients, objects, objects.workspace());
            }
        }
    }
}

/// 拖放（§6.13）：拖动中按指针命中画落点框；松手把文本派给落点窗口，
/// 并回一条 `EV_DRAG_END` 给源。落点是源自己（或空白）就只回 ok=0。
fn dnd_update(seat: &mut Seat, clients: &[Client], objects: &mut objects::Objects, btns: u8) {
    let Some(src) = seat.drag.as_ref().map(|d| d.0) else {
        return;
    };
    let hit = objects.hit(seat.x, seat.y);
    let hover = match hit {
        Some((owner, sid, _, _)) if owner != src => objects.surface_box(owner, sid),
        _ => None,
    };
    // 落点高亮由落点客户端自己画：只在"命中的人换了"时发两条事件
    // （旧的关、新的开），拖动期间几十 Hz 的指针移动不会变成事件洪水。
    let hover_owner = match hit {
        Some((owner, _, _, _)) if owner != src => Some(owner),
        _ => None,
    };
    if hover_owner != seat.drag_over {
        for (pid, on) in [(seat.drag_over, 0u32), (hover_owner, 1u32)] {
            if let Some(pid) = pid {
                if let Some(c) = clients.iter().find(|c| c.pid == pid) {
                    send_to(
                        c.events,
                        data::EV_DRAG_OVER,
                        0,
                        0,
                        &on.to_le_bytes(),
                    );
                }
            }
        }
        println!("[compd] dnd over {:?} -> {:?}", seat.drag_over, hover_owner);
        seat.drag_over = hover_owner;
    }
    objects.set_drag_hover(hover);
    if btns != 0 {
        return;
    }
    let Some((_, text)) = seat.drag.take() else { return };
    let mut accepted = false;
    if let Some((owner, _sid, lx, ly)) = hit {
        if owner != src {
            if let Some(c) = clients.iter().find(|c| c.pid == owner) {
                let mut body = Vec::with_capacity(12 + text.len());
                body.extend_from_slice(&(lx as i32).to_le_bytes());
                body.extend_from_slice(&(ly as i32).to_le_bytes());
                body.extend_from_slice(&(text.len() as u32).to_le_bytes());
                body.extend_from_slice(&text);
                send_to(c.events, data::EV_DROP, 0, 0, &body);
                println!(
                    "[compd] dnd drop -> owner={owner} at ({lx},{ly}) bytes={}",
                    text.len()
                );
                accepted = true;
            }
        }
    }
    if let Some(c) = clients.iter().find(|c| c.pid == src) {
        let body = (accepted as u32).to_le_bytes().to_vec();
        send_to(c.events, data::EV_DRAG_END, 0, 0, &body);
    }
    println!("[compd] dnd end ok={accepted}");
    // 落点窗口要先把提示带撤掉再重新提交；合成器这边 30ms 后补一次重合成，
    // 屏上才不会被"松手前一瞬"的提示带钉住。
    if let Some(r) = objects.drag_hover() {
        objects.schedule_repaint_after(r, 30_000_000);
    }
    objects.set_drag_hover(None);
    // 拖动结束：残留的高亮关掉（落点应用据此撤边框）。
    if let Some(pid) = seat.drag_over.take() {
        if let Some(c) = clients.iter().find(|c| c.pid == pid) {
            send_to(c.events, data::EV_DRAG_OVER, 0, 0, &0u32.to_le_bytes());
        }
    }
}

/// 触摸事件的合成阶段。
#[derive(Clone, Copy, PartialEq)]
enum TouchPhase {
    Down,
    Motion,
    Up,
}

/// 单指触摸流：按下 → DOWN、按住移动 → MOTION、抬起 → UP，每批后跟 FRAME。
///
/// 没有真触摸设备时由指针驱动（鼠标按下即"一根手指"），只投给注册了
/// `seat::GET_TOUCH` 且命中点在其 surface 上的客户端；没注册就完全不产生
/// 触摸流量，老客户端行为不变。
fn touch_sync(seat: &mut Seat, clients: &[Client], objects: &objects::Objects, phase: TouchPhase) {
    if phase == TouchPhase::Up {
        let Some(owner) = seat.touch_owner.take() else { return };
        let Some(c) = client_by_pid(clients, Some(owner)) else { return };
        if c.touch <= 0 {
            return;
        }
        let (lx, ly) = seat.touch_local;
        let mut body = Vec::new();
        body.extend_from_slice(&0u32.to_le_bytes()); // slot 0 = 单指
        body.extend_from_slice(&lx.to_le_bytes());
        body.extend_from_slice(&ly.to_le_bytes());
        send_to(c.touch, seat::EV_TOUCH_UP, 0, 0, &body);
        send_to(c.touch, seat::EV_TOUCH_FRAME, 0, 0, &[]);
        return;
    }

    let Some((owner, _, lx, ly)) = objects.hit(seat.x, seat.y) else { return };
    let Some(c) = client_by_pid(clients, Some(owner)) else { return };
    if c.touch <= 0 {
        return;
    }
    let (lx, ly) = (lx as i32, ly as i32);
    if phase == TouchPhase::Motion && seat.touch_local == (lx, ly) {
        return; // 原地不动不刷触摸
    }
    seat.touch_owner = Some(owner);
    seat.touch_local = (lx, ly);
    let op = if phase == TouchPhase::Down {
        seat::EV_TOUCH_DOWN
    } else {
        seat::EV_TOUCH_MOTION
    };
    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&lx.to_le_bytes());
    body.extend_from_slice(&ly.to_le_bytes());
    send_to(c.touch, op, 0, 0, &body);
    send_to(c.touch, seat::EV_TOUCH_FRAME, 0, 0, &[]);
}
