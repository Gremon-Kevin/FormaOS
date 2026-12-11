// kernel/src/platform/kbdout.rs — 键盘驱动数据面(内核态设备)
//
// 架构(D4:键盘=devmgr 管理的普通设备):
//   usb-kbd(xHCI HID) → hid_to_ps2 还原 Set-1 扫描码 → feed()
//   → 内核解码(keyboard::decode,带 shift/caps/ctrl/e0 状态)
//   → 解码字节流写 "kbdout" 共享环(内核创建,devmgr 设备视图)
//   → tty 直读(布局与旧 keybdmgr 版本一致:head@0 tail@4 cap@8 data@16)
//
// PS/2(IRQ1/8042/keybdmgr) 已整体删除:usb-kbd 是唯一键盘通路。
//
// 布局注:head=消费者(tty)推进,tail=生产者(内核)推进;cap=2048(2 的幂)。

use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use crate::sync::SpinLock;

/// 帧物理地址 init 后不变;feed()/feed_utf8() 可能来自 IRQ 上下文,
/// 用原子量避免 spin lock 自死锁。
static KBD_FRAME: AtomicU64 = AtomicU64::new(0);
static KBD_SHM: SpinLock<u64> = SpinLock::new(0);

const HEADER: usize = 16;
const KBD_BUF_SIZE: usize = 2048;

// ===== GUI（seat）字节队列：**与 tty 同一份解码结果** =====
//
// 键盘只有一个解码器（下面的 keyboard::decode）。tty 直接读 UTF-8 环；
// GUI 会话没有 tty 消费者，所以 feed() 把**同一段解码字节**再抄一份到这条
// 队列，由 `SYS_INPUT_BYTE_POP` 交给 compd/seat。此前 GUI 拿的是原始
// scancode、在用户态自己又解码一遍（compd 一张表、desktop 还有一张），
// 结果两套实现漂移：方向键、Tab 补齐在 GUI 里失效，按键也慢。现在用户态
// 只搬字节，那条原始码环连同 760 号 syscall 已整体删除。
const GUI_CAP: usize = 2048;
static GUI_BUF: [AtomicU8; GUI_CAP] = [const { AtomicU8::new(0) }; GUI_CAP];
static GUI_TAIL: AtomicU64 = AtomicU64::new(0);
static GUI_HEAD: AtomicU64 = AtomicU64::new(0);

fn gui_push(b: u8) {
    let tail = GUI_TAIL.load(Ordering::Relaxed);
    let head = GUI_HEAD.load(Ordering::Acquire);
    if tail.wrapping_sub(head) >= GUI_CAP as u64 {
        return;
    }
    GUI_BUF[(tail as usize) % GUI_CAP].store(b, Ordering::Relaxed);
    GUI_TAIL.store(tail.wrapping_add(1), Ordering::Release);
}

/// 弹一个已解码字节（761）。空队列 -EAGAIN。
pub fn gui_pop() -> Option<u8> {
    let head = GUI_HEAD.load(Ordering::Relaxed);
    let tail = GUI_TAIL.load(Ordering::Acquire);
    if head == tail {
        return None;
    }
    let b = GUI_BUF[(head as usize) % GUI_CAP].load(Ordering::Relaxed);
    GUI_HEAD.store(head.wrapping_add(1), Ordering::Release);
    Some(b)
}

/// 面向行规程的字节输出(与旧 keybdmgr emit 一致:VT100 序列逐字节)。
fn emit_bytes(frame: u64, data: &[u8]) {
    let ptr = frame as *mut u8;
    unsafe {
        let Some(ring) = ioq::byte_ring::ByteRing::attach(ptr) else {
            return;
        };
        ring.write(data);
    }
}

/// IRQ 上下文:消费一个原始 scancode,内核解码后写 kbdout 环。
/// 诊断：内核侧收到的扫描码数 / 解出的字节数（PS/2 IRQ1 与 usb-kbd 都汇到
/// 这里再进 kbdout 环）。
pub static FEED_SCANCODES: AtomicU64 = AtomicU64::new(0);
pub static FEED_BYTES: AtomicU64 = AtomicU64::new(0);

/// `(consumer_head, producer_tail)` —— 只读快照。
///
/// 环的**唯一所有者**是本模块（消费者是 tty，通过共享内存推进 head，没有
/// 系统调用）。统一中枢要回答"输入到底有没有被消费"，只需采样这两个游标，
/// 不必让 tty 再开一条上报通道（AGENTS.md 单一职责）。
pub fn positions() -> (u32, u32) {
    let frame = KBD_FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return (0, 0);
    }
    let ring = unsafe { ioq::byte_ring::ByteRing::attach(frame as *mut u8) };
    ring.map(|r| (r.write_pos(), r.read_pos())).unwrap_or((0, 0))
}

/// 恢复控制台的键盘输入：tty 不存在时，解码后的字节先落到这里，
/// 由 `boot_recovery_console` 轮询。单生产者（IRQ）/单消费者（恢复循环）。
static RECOVERY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
const RECOVERY_CAP: usize = 64;
static RBUF: [core::sync::atomic::AtomicU8; RECOVERY_CAP] =
    [const { core::sync::atomic::AtomicU8::new(0) }; RECOVERY_CAP];
static RPUSH: AtomicU64 = AtomicU64::new(0);
static RPOP: AtomicU64 = AtomicU64::new(0);

/// 进入/离开恢复控制台：开启后键盘字节不进 tty，改由恢复循环消费。
pub fn set_recovery(on: bool) {
    RECOVERY.store(on, Ordering::Release);
}

fn recovery_push(data: &[u8]) {
    for byte in data {
        let tail = RPUSH.load(Ordering::Acquire);
        let head = RPOP.load(Ordering::Acquire);
        if tail.wrapping_sub(head) as usize >= RECOVERY_CAP - 1 {
            return;
        }
        RBUF[(tail as usize) % RECOVERY_CAP].store(*byte, Ordering::Relaxed);
        RPUSH.store(tail.wrapping_add(1), Ordering::Release);
    }
}

/// 恢复控制台取一个键盘字节（无输入返回 None）。
pub fn recovery_input() -> Option<u8> {
    let head = RPOP.load(Ordering::Acquire);
    let tail = RPUSH.load(Ordering::Acquire);
    if head == tail {
        return None;
    }
    let byte = RBUF[(head as usize) % RECOVERY_CAP].load(Ordering::Relaxed);
    RPOP.store(head.wrapping_add(1), Ordering::Release);
    Some(byte)
}

// ===== 按键自动重复（typing autorepeat）=====
//
// 放在**内核**做，和 Linux 的输入层（drivers/input/input.c 的 autorepeat）同一个
// 位置：只有内核知道 make/break，用户态只看得到解码后的字节。重复走的是
// 同一个解码+投递路径，所以 TTY 与 GUI 的 seat 同时拿到一样的字节流——
// 不存在"TTY 能连删、GUI 不能"这种两套实现。
static REP_SC: AtomicU8 = AtomicU8::new(0);
static REP_DUE: AtomicU64 = AtomicU64::new(0);
/// 自动重复总开关。
///
/// 曾因抬起不清状态而刷屏（根因是 `decode()` 对 break 返回 None，清 REP
/// 的代码写在了提前 return 之后，见 `feed()`）。顺序修正后重新打开：
/// tap 只出一个字符，按住才按 500ms / 30ms 连发，松开立即停。
const REPEAT_ENABLED: bool = true;

/// 用 **TSC 墙钟纳秒**计时（`crate::time::now_ns()`）。
///
/// 曾用 PIT 的 `ticks()`（名义 100Hz，10ms 一格），但 tick 源是 LAPIC
/// one-shot，实测节拍与名义值不一致（按住 1.2s 出了 79 个字符 ≈ 15ms/
/// 次，是 30ms 的两倍多），延迟/周期全都偏快。自动重复是"手感"参数，
/// 必须挂在真实墙钟上，和 Linux 的 delay/deadline 一样用绝对时间。
const REP_DELAY_NS: u64 = 500_000_000; // 500ms
const REP_PERIOD_NS: u64 = 30_000_000; // 30ms
/// 单次按下的重复上限。正常连发到松开为止；这里兜的是"抬起报文丢了"的
/// 场景（xHCI 偶发丢中断时见过）：没有 break 就会一直连发下去，
/// Linux 也会这样刷屏，但对用户是明确的故障。上限后必须等下一次真实
/// 仿真（新的 make/break）才恢复，不会影响正常按住输入。
const REP_LIMIT: u32 = 300;
static REP_N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// 计时器每 tick 调一次：到点就把按住的 make code 重放一遍。
pub fn autorepeat_tick() {
    if !REPEAT_ENABLED {
        return;
    }
    let sc = REP_SC.load(Ordering::Relaxed);
    if sc == 0 {
        return;
    }
    let now = crate::time::now_ns();
    // **原子领取这一个重复时隙**：BSP 与 AP 的定时器都会调到这里，旧写法
    // 是"读-判断-写"，两个核可能同时判定到期、各自重放一遍 → 同一个键的
    // 连发变成双份。
    let mut due = REP_DUE.load(Ordering::Acquire);
    loop {
        if now < due {
            return;
        }
        match REP_DUE.compare_exchange(
            due,
            now + REP_PERIOD_NS,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(cur) => due = cur, // 另一核先领走了；用它的新值再判一次
        }
    }
    {
        let n = REP_N.fetch_add(1, Ordering::Relaxed) + 1;
        if n > REP_LIMIT {
            // 报一次就停：抬起报文丢了，继续重复只会把终端灌满。
            REP_SC.store(0, Ordering::Relaxed);
            crate::println!("[kbd] repeat capped after {} (break lost)", n);
            return;
        }
        // 重放只解码、不再走 feed() 的状态维护，也不重复推进修饰键状态：
        // 可重复的只有可打印字符，解码对它们没有副作用。
        if let Some(ev) = crate::keyboard::decode(sc) {
            emit_event(ev);
        }
    }
}

pub fn feed(sc: u8) {
    FEED_SCANCODES.fetch_add(1, Ordering::Relaxed);
    // 统一中枢：输入链路第 1 段（只入环，不打印；§12.17.5）。
    crate::diag::record(crate::diag::Domain::Input, 1, sc as u64, 0, 0);
    // GUI 的 seat 与 tty 读的是同一条解码结果（见文件头），这里不再维护
    // 原始 scancode 队列。
    if KBD_FRAME.load(Ordering::Acquire) == 0 {
        return;
    }
    // **抬起必须在这里处理，不能放在 decode 之后**：`decode()` 对绝大多数
    // 抬起码返回 None，旧顺序先 `let Some(ev) = decode(...) else { return }`
    // 就提前返回了，REP_SC 永远清不掉 → 自动重复以为键一直按着，一个 tap
    // 就无限回放（"打一个 r 出一堆 r、退格把整行删光"的真凶）。
    // 同时抑制这个抬起码对应的修饰键状态（decode 自己不处理普通键的 break）。
    if sc & 0x80 != 0 {
        REP_SC.store(0, Ordering::Relaxed);
    }
    // 只解码一次：`keyboard::decode` 自带修饰键/E0 前缀状态，重复解码会
    // 把状态机推两遍（Ctrl+箭头就是这样失效的）。状态维护与投递共用这一个 ev。
    let Some(ev) = crate::keyboard::decode(sc) else {
        return;
    };
    if REPEAT_ENABLED && sc & 0x80 == 0 && matches!(ev, crate::keyboard::KeyEvent::Char(_)) {
        REP_SC.store(sc, Ordering::Relaxed);
        REP_N.store(0, Ordering::Relaxed);
        REP_DUE.store(crate::time::now_ns() + REP_DELAY_NS, Ordering::Relaxed);
    } else {
        REP_SC.store(0, Ordering::Relaxed);
    }
    emit_event(ev);
}

/// 把一个已解码事件投给 tty 环与 GUI 队列。
fn emit_event(ev: crate::keyboard::KeyEvent) {
    let frame = KBD_FRAME.load(Ordering::Acquire);
    // 字节输出缓冲(单事件最多 8 字节:Delete/PageUp/Down 的 VT100 序列)
    let mut out = [0u8; 8];
    let mut n = 0usize;
    use crate::keyboard::KeyEvent;
    match ev {
        KeyEvent::Char(seq) => {
            let mut off = 0usize;
            if crate::keyboard::alt_down() {
                out[0] = 0x1b;
                off = 1;
            }
            let len = seq.len().min(out.len() - off);
            out[off..off + len].copy_from_slice(&seq[..len]);
            n = off + len;
        }
        KeyEvent::Escape => {
            out[0] = 0x1b;
            n = 1;
        }
        KeyEvent::ArrowUp => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2A");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[A");
                n = 3;
            }
        }
        KeyEvent::ArrowDown => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2B");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[B");
                n = 3;
            }
        }
        KeyEvent::ArrowRight => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2C");
                n = 6;
            } else if crate::keyboard::ctrl_down() {
                out[..6].copy_from_slice(b"\x1b[1;5C");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[C");
                n = 3;
            }
        }
        KeyEvent::ArrowLeft => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2D");
                n = 6;
            } else if crate::keyboard::ctrl_down() {
                out[..6].copy_from_slice(b"\x1b[1;5D");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[D");
                n = 3;
            }
        }
        KeyEvent::Home => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2H");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[H");
                n = 3;
            }
        }
        KeyEvent::End => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2F");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[F");
                n = 3;
            }
        }
        KeyEvent::Delete => {
            out[..4].copy_from_slice(b"\x1b[3~");
            n = 4;
        }
        KeyEvent::PageUp => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[5;2~");
                n = 6;
            } else {
                out[..4].copy_from_slice(b"\x1b[5~");
                n = 4;
            }
        }
        KeyEvent::PageDown => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[6;2~");
                n = 6;
            } else {
                out[..4].copy_from_slice(b"\x1b[6~");
                n = 4;
            }
        }
        KeyEvent::Func(k) => {
            let seq: &[u8] = match k {
                1 => b"\x1bOP",
                2 => b"\x1bOQ",
                3 => b"\x1bOR",
                4 => b"\x1bOS",
                5 => b"\x1b[15~",
                6 => b"\x1b[17~",
                7 => b"\x1b[18~",
                8 => b"\x1b[19~",
                9 => b"\x1b[20~",
                10 => b"\x1b[21~",
                11 => b"\x1b[23~",
                12 => b"\x1b[24~",
                _ => b"",
            };
            let len = seq.len().min(out.len());
            out[..len].copy_from_slice(&seq[..len]);
            n = len;
        }
        KeyEvent::Insert => {
            out[..4].copy_from_slice(b"\x1b[2~");
            n = 4;
        }
        KeyEvent::BackTab => {
            out[..3].copy_from_slice(b"\x1b[Z");
            n = 3;
        }
        KeyEvent::ShiftEscape => {
            out[..7].copy_from_slice(b"\x1b[27;2u");
            n = 7;
        }
        KeyEvent::CtrlShiftChar(c) => {
            // CSI <codepoint> ; 6 u(6 = Ctrl+Shift);tty 用作剪贴板快捷键。
            out[0] = 0x1b;
            out[1] = b'[';
            let v = c as u32;
            out[2] = b'0' + ((v / 100) % 10) as u8;
            out[3] = b'0' + ((v / 10) % 10) as u8;
            out[4] = b'0' + (v % 10) as u8;
            out[5] = b';';
            out[6] = b'6';
            out[7] = b'u';
            n = 8;
        }
        KeyEvent::CtrlChar(c) => {
            out[0] = c - b'a' + 1;
            n = 1;
        }
        KeyEvent::Unknown => {}
    }
    if n > 0 {
        FEED_BYTES.fetch_add(n as u64, Ordering::Relaxed);
        // GUI 的字节副本：与 tty 读的是同一段解码结果（不改变 UTF-8 环语义）。
        for &b in &out[..n] {
            gui_push(b);
        }
        if RECOVERY.load(Ordering::Acquire) {
            recovery_push(&out[..n]);
            return;
        }
        if frame != 0 {
            emit_bytes(frame, &out[..n]);
        }
        // 控制台输入到了:kbdout 是共享环(无 poll 语义),必须显式叫醒
        // 正在做有界超时 poll 的消费者(tty),否则它要等满 poll 超时才
        // 来消费——单核下单字符延迟就是这个超时。stdin 读端同理。
        // IRQ 上下文:只 try 表锁,拿不到就由 tick 重扫（0005 §12.82）。
        crate::syscall::wake_input_waiters();
    }
}

/// UTF-8 字节流直接入环:IME 服务/自动化注入用,绕过 scancode 解码。
/// 与 feed() 同语义(写 kbdout 环 + 唤醒 stdin 读端),仅数据来源不同。
/// len 上限 64 字节(一次 IME commit 的合理上界;环 2048B 天然背压)。
pub fn feed_utf8(data: &[u8]) {
    let frame = KBD_FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return;
    }
    if data.is_empty() || data.len() > 64 {
        return;
    }
    for &b in data {
        gui_push(b);
    }
    emit_bytes(frame, data);
    crate::syscall::wake_input_waiters();
}

/// boot 时创建 "kbdout" 共享环(tty 按名 lookup+attach,与旧协议一致)。
pub fn init() {
    let Some(frame) = crate::pmm::alloc_kind(crate::pmm::FrameKind::Below(0x4000_0000)) else {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "[kbdout] no low frame");
        return;
    };
    crate::pmm::inc_refcount(frame);
    let shm = crate::vmm::anon_shm_alloc_id();
    let frame = match crate::vmm::anon_shm_frame_insert(shm, 0, frame) {
        Ok(()) => frame,
        Err(existing) => {
            if crate::pmm::dec_refcount(frame) == 0 {
                unsafe { crate::pmm::free_frames(frame, 1) };
            }
            crate::pmm::inc_refcount(existing);
            existing
        }
    };
    crate::ipc_namespace::shm_register(b"kbdout", shm);
    *KBD_SHM.lock() = shm;
    let ptr = frame as *mut u8;
    // 低 1GiB 恒等映射:IRQ 上下文直访物理地址,不经 phys_win。
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        *(ptr.add(8) as *mut u32) = KBD_BUF_SIZE as u32;
    }
    KBD_FRAME.store(frame, Ordering::Release);
}
// PS/2 已删除:8042 tick 兜底轮询(tick_drain)随 IRQ1 路径一并移除,
// usb-kbd(xHCI HID)经 feed() 是唯一键盘通路。
