// 标准 Rust 程序：_start 由 build-std 内建 entry 提供，POSIX 面经 libc 共享库。

// ===== tty：控制台 pty 进程（全局唯一） =====
//
// 职责（见 docs/modules/tty-design.md §4）：
//   1. 独占 kbdout 键盘环（内核键盘设备产出；login/sh 不直读）
//   2. 槽位 0 = 控制台 pty：键盘输入经 libtty 行规程 → 整行写 master
//   3. 输出线程：read(master) → ONLCR → 写串口（fd 1）
//
// 数据流：
//   键 → keybdmgr 解码 → kbdout 环 → tty 行规程
//         ├─ 回显 → 写串口
//         └─ 整行 → write(master) → slave(fd0) 读
//   slave 输出 → write(master) → tty read(master) → ONLCR → 串口
//
// P1 单线程轮询：poll(master, POLLIN) 非阻塞检查输出，kbdout 轮询输入。

// 行规程统一来自 libs/libtty（2026-10-21 精简：内嵌分叉副本删除，
// RawByte/CR→LF/tab 直通语义已合并回上游唯一源）。
use libc;

const TIOCSPTLCK: u64 = 0x40045431;
const TCGETS: u64 = 0x5401;
const TIOCGPGRP: u64 = 0x540F;
const SIGINT: u32 = 2;
const SIGQUIT: u32 = 3;
const SIGKILL: u32 = 9;
const SIGTSTP: u32 = 20;

/// 与内核 pty.rs 布局一致（60B）：iflag(4) oflag(4) cflag(4) lflag(4) line(1) cc(32) ispeed(4) ospeed(4)
const TERMIOS_LFLAG_OFF: usize = 12;
const TERMIOS_CC_OFF: usize = 17;
const TERMIOS_CC_LEN: usize = 19; // libtty 只用 VINTR..VEOL2

/// 每键处理前同步内核 termios（TCGETS → libtty 行规程标志）。
/// 人类输入频率下一次 ioctl 开销可忽略；raw/canonical 切换立即生效。
fn sync_line_state(mfd: u32, st: &mut libtty::LineState) {
    let mut raw = [0u8; 60];
    let rc = unsafe { libc::ioctl(mfd as i32, TCGETS as libc::c_ulong, raw.as_mut_ptr()) };
    if rc < 0 {
        return;
    }
    let lflag = u32::from_le_bytes(raw[TERMIOS_LFLAG_OFF..TERMIOS_LFLAG_OFF + 4].try_into().unwrap());
    let cc = &raw[TERMIOS_CC_OFF..TERMIOS_CC_OFF + TERMIOS_CC_LEN];
    st.apply_termios(lflag, cc);
}

// ===== Forma 特有 syscall(经 libc 声明; libc.so 实现与内核直通) =====

fn devmgr_lookup(name: &[u8]) -> i64 {
    unsafe { libsystem::api::devmgr_lookup(name.as_ptr() as *const libc::c_char) }
}
fn devmgr_attach(shm: u64) -> i64 {
    unsafe { libsystem::api::devmgr_attach(shm) }
}
fn sys_pty_alloc(path: &mut [u8]) -> i32 {
    // flags=1：控制台分配（槽位 0，双 tty 防呆 EBUSY）
    unsafe { libsystem::api::pty_alloc(path.as_mut_ptr() as *mut libc::c_char, path.len(), 1) }
}
fn sys_pty_query(buf: &mut [u8]) -> i32 {
    // flags=0：枚举全部槽位（每槽 20B）
    unsafe { libsystem::api::pty_query(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) }
}

// ===== kbdout 消费（与旧 login 布局一致：head@0 tail@4 cap@8 data@16） =====

static mut KBD_PTR: *mut u8 = core::ptr::null_mut();

// ===== console 服务链接（外部 console;缺失时回退本进程 UCR） =====
//
// 鼠标/选区/指针/剪贴板 UI 全部属于 console 服务；tty 只做 pty/行规程。
// 三只共享环由 libconsole 统一定义：
//   consout  tty → console  输出字节
//   consin   console → tty  鼠标上报/粘贴/DSR-DA 回复
//   consctl  tty → console  滚动/复制/剪切/粘贴/键盘选区
#[allow(static_mut_refs)]
static mut EXT_OUT: Option<libconsole::Ring> = None;
#[allow(static_mut_refs)]
static mut EXT_IN: Option<libconsole::Ring> = None;
#[allow(static_mut_refs)]
static mut EXT_CTL: Option<libconsole::Ring> = None;
#[allow(static_mut_refs)]
static mut OUT_Q: Option<Vec<u8>> = None;

fn ext_active() -> bool {
    unsafe { EXT_OUT.is_some() }
}

/// 等待 console 服务建立共享环。超时返回 false → 回退本进程 UCR。
fn ext_init() -> bool {
    const NAMES: [&[u8]; 3] = [b"consout\0", b"consin\0", b"consctl\0"];
    for _ in 0..200 {
        let o = libconsole::Ring::attach(NAMES[0]);
        let i = libconsole::Ring::attach(NAMES[1]);
        let c = libconsole::Ring::attach(NAMES[2]);
        if let (Some(o), Some(i), Some(c)) = (o, i, c) {
            unsafe {
                EXT_OUT = Some(o);
                EXT_IN = Some(i);
                EXT_CTL = Some(c);
            }
            return true;
        }
        nsleep(20);
    }
    false
}

/// 输出入环(非阻塞)。环满时留在队列里下一轮继续,绝不阻塞 pty 读。
fn ext_queue_output(data: &[u8]) {
    unsafe {
        let q = OUT_Q.get_or_insert_with(Vec::new);
        // 1 MiB 上限:console 长期不消费时丢弃新输出,保住 tty 主循环。
        if q.len() + data.len() <= 1 << 20 {
            q.extend_from_slice(data);
        }
        ext_flush_output();
    }
}

fn ext_flush_output() {
    let Some(out) = (unsafe { EXT_OUT.as_ref() }) else { return };
    unsafe {
        let q = OUT_Q.get_or_insert_with(Vec::new);
        let mut off = 0usize;
        while off < q.len() {
            let w = out.write(&q[off..]);
            if w == 0 {
                break;
            }
            off += w;
        }
        if off > 0 {
            q.drain(..off);
        }
    }
}

/// 从 consin 取 console 产生的输入(鼠标上报/粘贴/回复)交给 pty。
fn ext_drain_input(mfd: i32, pend: &mut PendingInput) {
    let Some(inp) = (unsafe { EXT_IN.as_ref() }) else { return };
    let mut buf = [0u8; 2048];
    loop {
        let n = inp.read(&mut buf);
        if n == 0 {
            break;
        }
        pend.push(&buf[..n]);
        pend.flush(mfd);
        if n < buf.len() {
            break;
        }
    }
}

/// 一条控制动作:外部 console 走 consctl;回退模式直接调本进程 UCR。
fn console_op(op: u8, a: i32, b: i32) {
    if ext_active() {
        if let Some(ctl) = unsafe { EXT_CTL.as_ref() } {
            let rec = libconsole::encode_ctl(op, a, b);
            let mut off = 0usize;
            while off < rec.len() {
                let w = ctl.write(&rec[off..]);
                if w == 0 {
                    break;
                }
                off += w;
            }
        }
        return;
    }
    match op {
        libconsole::CTL_SCROLL => {
            let _ = unsafe { libsystem::api::console_scroll(a, b) };
        }
        libconsole::CTL_COPY => copy_selection_to_clipboard(),
        libconsole::CTL_CUT => {
            copy_selection_to_clipboard();
            let _ = unsafe { libsystem::api::console_selection_delete() };
        }
        libconsole::CTL_SEL_LEFT => { let _ = unsafe { libsystem::api::console_selection_key(0) }; }
        libconsole::CTL_SEL_RIGHT => { let _ = unsafe { libsystem::api::console_selection_key(1) }; }
        libconsole::CTL_SEL_HOME => { let _ = unsafe { libsystem::api::console_selection_key(2) }; }
        libconsole::CTL_SEL_END => { let _ = unsafe { libsystem::api::console_selection_key(3) }; }
        libconsole::CTL_SEL_CANCEL => { let _ = unsafe { libsystem::api::console_selection_key(4) }; }
        libconsole::CTL_SEL_ALL => { let _ = unsafe { libsystem::api::console_selection_key(5) }; }
        _ => {}
    }
}

/// 回退模式(无 console 服务)下的选区复制;正常路径 console 服务自己做。
fn copy_selection_to_clipboard() {
    let mut buf = vec![0u8; 16384];
    let n = unsafe { libsystem::api::console_selection_copy(buf.as_mut_ptr(), buf.len()) };
    if n > 0 {
        unsafe { libsystem::api::clipboard_set(buf.as_ptr(), n as usize) };
    }
}

/// 回退模式下的粘贴(bracketed paste 包裹,多行不立即执行)。
fn paste_clipboard(mfd: i32) {
    let mut buf = vec![0u8; 16384];
    let n = unsafe { libsystem::api::clipboard_get(buf.as_mut_ptr(), buf.len()) };
    if n <= 0 {
        return;
    }
    let begin = b"\x1b[200~";
    let end = b"\x1b[201~";
    unsafe {
        libc::write(mfd, begin.as_ptr() as *const libc::c_void, begin.len());
        libc::write(mfd, buf.as_ptr() as *const libc::c_void, n as usize);
        libc::write(mfd, end.as_ptr() as *const libc::c_void, end.len());
    }
}

fn kbdout_init() -> bool {
    unsafe {
        if !KBD_PTR.is_null() {
            return true;
        }        let shm = devmgr_lookup(b"kbdout\0");
        if shm <= 0 {
            kbd_log_once(1);
            return false;
        }
        let va = devmgr_attach(shm as u64);
        if va <= 0 {
            kbd_log_once(2);
            return false;
        }
        // 脏环防护：magic 检查（P1 最小：cap 必须为 2 的幂且在合理范围）
        let cap = core::ptr::read_volatile((va as *const u32).add(2)) as u32;
        if cap < 16 || cap > (1 << 20) || !cap.is_power_of_two() {
            kbd_log_once(3);
            return false;
        }
        KBD_PTR = va as *mut u8;
        true
    }
}

/// 输入链路取证：kbdout 映射失败 / 首次取到字节，各打一次。
///
/// 现场（0005 §12.11.13）：失败启动里内核已解出 5 个字节（`[IN] scan|byte`
/// 有值），但 `[PTY] bytes in|out` 一直是 0 —— 字节停在 kbdout 环里没进 pty。
/// 这两个标记用来区分"tty 根本没映射到环"与"映射了但取不到/取到后没写出去"。
static mut KBD_LOGGED: u8 = 0;
fn kbd_log_once(step: u8) {
    let msg: &[u8] = match step {
        1 => b"[tty] kbdout lookup FAILED\n",
        2 => b"[tty] kbdout attach FAILED\n",
        3 => b"[tty] kbdout cap INVALID\n",
        _ => return,
    };
    unsafe {
        let seen = &raw const KBD_LOGGED;
        if (*seen) & (1 << (step - 1)) != 0 {
            return;
        }
        (*(&raw mut KBD_LOGGED)) |= 1 << (step - 1);
    }
    out_serial_gpu(msg);
}

fn kbd_char() -> Option<u8> {
    if !kbdout_init() {
        return None;
    }
    unsafe {
        let ptr = KBD_PTR;
        let head = core::ptr::read_volatile(ptr as *const u32);
        let tail = core::ptr::read_volatile((ptr as *const u32).add(1));
        if head == tail {
            return None;
        }
        let cap = core::ptr::read_volatile((ptr as *const u32).add(2)) as u32;
        if head >= cap || tail >= cap {
            return None;
        }
        let b = core::ptr::read_volatile(ptr.add(16 + (head & (cap - 1)) as usize));
        core::ptr::write_volatile(ptr as *mut u32, (head + 1) & (cap - 1));
        Some(b)
    }
}

fn nsleep(ms: u64) {
    let req = libc::timespec { tv_sec: 0, tv_nsec: (ms * 1_000_000) as i64 };
    let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
}

/// 单调毫秒（CLOCK_MONOTONIC）。用于**阶段超时自报**：正常路径零成本，
/// 某一阶段（poll/read/write/ioctl）卡住 >1.5s 时直接说出卡在哪一步。
fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    let _ = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

/// ^C 三级升级状态:0=空闲,1=已发 SIGINT,2=已发 SIGQUIT。
/// 500ms 窗口内连按逐级升级;超时或非 ^C 信号后回空闲。
static INTR_STAGE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static INTR_TIME: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// 把信号字符映射为实际要发送的信号(含 ^C 升级)。
fn map_signal_char(c: u8) -> Option<u32> {
    use core::sync::atomic::Ordering;
    if c != 0x03 {
        // 其他信号字符不参与升级,并清空 ^C 状态。
        INTR_STAGE.store(0, Ordering::Relaxed);
        return match c {
            0x1c => Some(SIGQUIT),
            0x1a => Some(SIGTSTP),
            _ => None,
        };
    }
    let now = now_ms();
    let prev = INTR_STAGE.load(Ordering::Relaxed);
    let last = INTR_TIME.load(Ordering::Relaxed);
    let stage = if prev == 0 || now.saturating_sub(last) > 500 {
        1
    } else {
        (prev + 1).min(3)
    };
    INTR_STAGE.store(stage, Ordering::Relaxed);
    INTR_TIME.store(now, Ordering::Relaxed);
    Some(match stage {
        1 => SIGINT,
        2 => SIGQUIT,
        _ => SIGKILL,
    })
}

/// 阶段自报：`let v = staged!(3, { ... });`
///
/// 目的：控制台整块卡死时，串口里直接留下"卡在哪个 syscall"的字样。
/// 这个 bug 已经反复证明"外部采样（vCPU 寄存器/周期性 dump）会把现象
/// 藏起来或给出误导性结果"，只有被测进程自己报才可靠。
/// tty 侧诊断输出（0005 §12.77）：**主走 fd1**（内核 print 镜像串口）。
///
/// 不能用 `SYS_UDRV_DBG_PRINT` 作为唯一通道：它 root-only，而 tty 启动后
/// 已 drop privilege → EPERM 静默丢，前面几轮 `[tty] enter phase=` 一条
/// 都没出现就是这个原因。udrv 仍带上作为兜底（有权限时更可靠）。
fn diag(msg: &[u8]) {
    let _ = unsafe { libc::write(1, msg.as_ptr() as *const libc::c_void, msg.len()) };
    unsafe { libsystem::api::udrv_dbg_print(msg.as_ptr(), msg.len() as u32) };
}

macro_rules! staged {
    ($id:expr, $body:expr) => {{
        // 一旦某个阶段变慢（>300 ms），后续每轮**进入阶段前**就打一行
        // （0005 §12.77）：旧实现只在阶段**返回后**才报 `STALL phase=`，
        // 而"永久卡死"的那一次永远不返回 → 串口里什么都没有。
        // 现在最后一条 `enter phase=N` 就指认卡在哪一步。
        //
        // 但**默认必须闭嘴**：这个标记每 250 ms 一条，而测试侧的"串口安静"
        // 判据是 300 ms —— 常开会让 shfeat 的 waitSerialQuiet 永远等不到
        // 安静（实测单用例跑了 78 分钟）。排障时用环境变量打开：
        //   FORMA_TTY_TRACE=1
        // 正常运行时只保留 >1500 ms 的 STALL 一条（那本身就可疑）。
        {
            use core::sync::atomic::{AtomicU64, Ordering};
            static SLOW: AtomicU64 = AtomicU64::new(0);
            static LAST: AtomicU64 = AtomicU64::new(0);
            static TRACE: AtomicU64 = AtomicU64::new(u64::MAX);
            let trace = {
                let t = TRACE.load(Ordering::Relaxed);
                if t == u64::MAX {
                    let on = std::env::var_os("FORMA_TTY_TRACE").is_some() as u64;
                    TRACE.store(on, Ordering::Relaxed);
                    on
                } else {
                    t
                }
            };
            let now = now_ms();
            let due = now.saturating_sub(LAST.load(Ordering::Relaxed)) >= 250;
            if trace != 0 && (SLOW.load(Ordering::Relaxed) != 0 || due) {
                LAST.store(now, Ordering::Relaxed);
                let msg = format!("[tty] enter phase={}\n", $id);
                diag(msg.as_bytes());
            }
        }
        let __t0 = now_ms();
        let __r = $body;
        let __dt = now_ms().saturating_sub(__t0);
        {
            use core::sync::atomic::{AtomicU64, Ordering};
            static SLOW: AtomicU64 = AtomicU64::new(0);
            SLOW.store(if __dt > 300 { 1 } else { 0 }, Ordering::Relaxed);
        }
        if __dt > 1500 {
            let msg = format!("[tty] STALL phase={} ms={}\n", $id, __dt);
            diag(msg.as_bytes());
        }
        __r
    }};
}

fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

// ===== 输出：ONLCR 变换后写串口 =====

/// TIOCSWINSZ(与 libc 的 TIOCGWINSZ 配对);SIGWINCH=28。
const TIOCSWINSZ: libc::c_ulong = 0x5414;
const SIGWINCH: libc::c_int = 28;

/// OSC 50 改字号后 UCR 网格会变;同步 pty winsize 并通知前台进程组。
fn sync_winsize(mfd: libc::c_int, last: &mut (u16, u16)) {
    let (mut cols, mut rows) = (0u16, 0u16);
    if ext_active() {
        if let Some(out) = unsafe { EXT_OUT.as_ref() } {
            let (c, r) = out.size();
            cols = c;
            rows = r;
        }
    } else if unsafe { libsystem::api::console_size(&mut cols, &mut rows) } != 1 {
        return;
    }
    if cols == 0 || rows == 0 {
        return;
    }
    if (cols, rows) == *last {
        return;
    }
    *last = (cols, rows);
    let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
    if unsafe { libc::ioctl(mfd, TIOCSWINSZ, &ws as *const libc::winsize) } == 0 {
        let mut pgid: i32 = 0;
        if unsafe {
            libc::ioctl(mfd, TIOCGPGRP as libc::c_ulong, &mut pgid as *mut i32)
        } >= 0
            && pgid > 0
        {
            let _ = unsafe { libc::kill(-pgid, SIGWINCH) };
        }
    }
}

enum KeyAction {
    Scroll(i32, i32),
    Copy,
    Cut,
    Paste,
    SelLeft,
    SelRight,
    SelHome,
    SelEnd,
    SelCancel,
    SelAll,
}

/// 识别滚动、剪贴板、键盘选区快捷键(完整编码;一次键事件一条)。
fn match_key(b: &[u8]) -> Option<(KeyAction, usize)> {
    const SCROLL: [(&[u8], i32, i32); 4] = [
        (b"\x1b[5;2~", 1, 0),
        (b"\x1b[6;2~", -1, 0),
        (b"\x1b[1;2A", 0, 1),
        (b"\x1b[1;2B", 0, -1),
    ];
    for (pat, pages, lines) in SCROLL {
        if b.starts_with(pat) {
            return Some((KeyAction::Scroll(pages, lines), pat.len()));
        }
    }
    const SIMPLE: [(&[u8], KeyAction); 8] = [
        (b"\x1b[99;6u", KeyAction::Copy),
        (b"\x1b[120;6u", KeyAction::Cut),
        (b"\x1b[118;6u", KeyAction::Paste),
        (b"\x1b[1;2D", KeyAction::SelLeft),
        (b"\x1b[1;2C", KeyAction::SelRight),
        (b"\x1b[1;2H", KeyAction::SelHome),
        (b"\x1b[1;2F", KeyAction::SelEnd),
        (b"\x1b[97;6u", KeyAction::SelAll),
    ];
    for (pat, act) in SIMPLE {
        if b.starts_with(pat) {
            return Some((act, pat.len()));
        }
    }
    // Shift+Esc(DECSCUSR 之外的自定义 CSI-u 编码)。
    if b.starts_with(b"\x1b[27;2u") {
        return Some((KeyAction::SelCancel, 7));
    }
    None
}

/// 所有由 tty 消费的完整控制序列(判断"当前后缀是否只是某个序列的前缀")。
fn key_patterns() -> [&'static [u8]; 13] {
    [
        b"\x1b[5;2~",
        b"\x1b[6;2~",
        b"\x1b[1;2A",
        b"\x1b[1;2B",
        b"\x1b[99;6u",
        b"\x1b[120;6u",
        b"\x1b[118;6u",
        b"\x1b[1;2D",
        b"\x1b[1;2C",
        b"\x1b[1;2H",
        b"\x1b[1;2F",
        b"\x1b[97;6u",
        b"\x1b[27;2u",
    ]
}

fn is_partial_key(s: &[u8]) -> bool {
    !s.is_empty() && key_patterns().iter().any(|p| p.len() > s.len() && p.starts_with(s))
}

/// 跨 read() 的控制序列残留:串口可能把一条序列拆成多次到达,
/// 上一轮的半截必须与下一轮拼接后再匹配,否则会漏进行规程被回显。
static mut KEY_CARRY: [u8; 16] = [0; 16];
static mut KEY_CARRY_LEN: usize = 0;
static mut KEY_CARRY_MS: u64 = 0;

/// 从一批键盘字节里摘掉控制快捷键;其余字节原样返回。
fn filter_keys(inp: &[u8], out: &mut [u8], mfd: i32) -> usize {
    let now = now_ms();
    let mut o = 0usize;
    // 孤立 ESC 超时(~50ms 无后续字节):按普通 Esc 交付。
    unsafe {
        if KEY_CARRY_LEN == 1
            && KEY_CARRY[0] == 0x1b
            && now.saturating_sub(KEY_CARRY_MS) > 50
        {
            if o < out.len() {
                out[o] = 0x1b;
                o += 1;
            }
            KEY_CARRY_LEN = 0;
        }
    }
    let mut buf = [0u8; 320];
    let mut blen = unsafe { KEY_CARRY_LEN };
    unsafe { buf[..blen].copy_from_slice(&KEY_CARRY[..blen]) };
    let n = inp.len().min(buf.len() - blen);
    buf[blen..blen + n].copy_from_slice(&inp[..n]);
    blen += n;

    let mut i = 0usize;
    while i < blen {
        if let Some((act, used)) = match_key(&buf[i..blen]) {
            match act {
                KeyAction::Scroll(pages, lines) => {
                    console_op(libconsole::CTL_SCROLL, pages, lines);
                }
                KeyAction::Copy => console_op(libconsole::CTL_COPY, 0, 0),
                KeyAction::Cut => console_op(libconsole::CTL_CUT, 0, 0),
                KeyAction::Paste => {
                    if ext_active() {
                        console_op(libconsole::CTL_PASTE, 0, 0);
                    } else {
                        paste_clipboard(mfd);
                    }
                }
                KeyAction::SelLeft => console_op(libconsole::CTL_SEL_LEFT, 0, 0),
                KeyAction::SelRight => console_op(libconsole::CTL_SEL_RIGHT, 0, 0),
                KeyAction::SelHome => console_op(libconsole::CTL_SEL_HOME, 0, 0),
                KeyAction::SelEnd => console_op(libconsole::CTL_SEL_END, 0, 0),
                KeyAction::SelCancel => console_op(libconsole::CTL_SEL_CANCEL, 0, 0),
                KeyAction::SelAll => console_op(libconsole::CTL_SEL_ALL, 0, 0),
            }
            i += used;
        } else if is_partial_key(&buf[i..blen]) {
            // 半截序列:留到下一次 read 拼完整。
            break;
        } else {
            if o < out.len() {
                out[o] = buf[i];
                o += 1;
            }
            i += 1;
        }
    }
    let rem = blen - i;
    unsafe {
        if rem > 0 && rem <= KEY_CARRY.len() {
            KEY_CARRY[..rem].copy_from_slice(&buf[i..blen]);
            KEY_CARRY_LEN = rem;
            KEY_CARRY_MS = now;
        } else {
            KEY_CARRY_LEN = 0;
        }
    }
    o
}

/// DSR/DA 回复写回 pty master(应用从 stdin 读)。
/// 外部 console 模式下回复经 consin 环,由主循环统一排空。
fn drain_console_replies(mfd: libc::c_int) {
    if ext_active() {
        return;
    }
    let mut buf = [0u8; 128];
    loop {
        let n = unsafe { libsystem::api::console_reply(buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let _ = unsafe {
            libc::write(mfd, buf.as_ptr() as *const libc::c_void, n as usize)
        };
    }
}

/// 串口 + GPU 双写。
/// GPU 面:字体渲染/字形 LRU/宽字符判定全在用户态(libsystem fbconsole
/// UCR,懒接管;返回 0 = 渲染器未就绪,此时由内核 Terminus 维护
/// console 经 fd1 兜底渲染,不双绘)。
/// 串口面:fd1=Stdout 经内核 print! 镜像串口(接管后内核不再写 GPU),
/// boot log 同时继续捕获全量输出。
fn out_serial_gpu(data: &[u8]) {
    // 外部 console:输出经 consout 环交给 console 服务;串口镜像也由
    // console 负责(fd1→内核 console),这里绝不能再写 fd1,否则同一段
    // 文本会被渲染两次。
    if ext_active() {
        ext_queue_output(data);
        return;
    }
    // 回退路径(无 console 服务):本进程用户态渲染器 + fd1 串口镜像。
    let rendered = unsafe { libsystem::api::console_write(data.as_ptr(), data.len()) };
    let n = unsafe { libc::write(1, data.as_ptr() as *const libc::c_void, data.len()) };
    if rendered == 0 && n < 0 {
        // 两条都不可用（无接管 + fd1 镜像失效）：直通内核 console，
        // 保证文字仍能到 VGA/串口这条权威通道。
        unsafe { libsystem::api::console_write_kernel(data.as_ptr(), data.len()) };
    }
    // 取证：fd1（串口镜像 / harness 的权威文本通道）写失败时必须留痕。
    // 现场形态是"屏幕（framebuffer 渲染）正常、串口整块静音"——如果这里
    // 打印出来，就证明是 write(1) 失败（fd 被换掉/失效），而不是渲染问题。
    // 诊断通过 console_write 走**屏幕**，因为串口此时已经不可用。
    if n < 0 {
        use core::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) < 3 {
            let e = unsafe { *libc::__errno_location() };
            let msg = format!("[tty] fd1 write failed n={} errno={}\n", n, e);
            unsafe { libsystem::api::console_write(msg.as_ptr(), msg.len()) };
        }
    }
}

fn out_transform_and_write(data: &[u8]) {
    // \n → \r\n；其余原样。分批写，避免一次性大缓冲。
    let mut out = [0u8; 1024];
    let mut o = 0usize;
    for &b in data {
        if b == b'\n' {
            out[o] = b'\r';
            o += 1;
            if o >= out.len() {
                out_serial_gpu(&out[..o]);
                o = 0;
            }
        }
        out[o] = b;
        o += 1;
        if o >= out.len() {
            out_serial_gpu(&out[..o]);
            o = 0;
        }
    }
    if o > 0 {
        out_serial_gpu(&out[..o]);
    }
}

fn echo_write(op: libtty::EchoOp) {
    match op {
        libtty::EchoOp::Char(c) => {
            let b = [c];
            out_serial_gpu(&b);
        }
        libtty::EchoOp::Backspace => {
            let b = *b"\x08 \x08";
            out_serial_gpu(&b);
        }
        libtty::EchoOp::Newline => {
            let b = *b"\r\n";
            out_serial_gpu(&b);
        }
    }
}

/// 回显字节序列化(供批量合并):写进 out 并返回字节数。
/// 调用方保证 out 至少还剩 3 字节(最长的是退格的 "\x08 \x08")。
fn echo_bytes(op: libtty::EchoOp, out: &mut [u8]) -> usize {
    match op {
        libtty::EchoOp::Char(c) => {
            out[0] = c;
            1
        }
        libtty::EchoOp::Backspace => {
            out[..3].copy_from_slice(b"\x08 \x08");
            3
        }
        libtty::EchoOp::Newline => {
            out[..2].copy_from_slice(b"\r\n");
            2
        }
    }
}

/// 待投递到 pty 主端的输入字节（跨主循环迭代保留）。
///
/// **为什么必须是非阻塞队列**：tty 是单线程循环，既要"写输入到主端"，又要
/// "读主端把 shell 输出显示出来"。如果它阻塞在写上（主端缓冲满），shell 就会
/// 阻塞在"写输出"上（tty 没在读）→ **双向管道互锁**，两边永远不推进。
/// 现场形态：命令行回显到一半停住、串口彻底安静（UART LSR=0x60 空闲，说明
/// 根本不是串口背压）、系统其余部分正常。bootprobe/sudo2 偶发 300~750s
/// 超时就是它。
///
/// 现在写只做"尽力投递"：短写就把剩余留在队列里，下一轮循环（10ms）继续；
/// 队列满才留痕丢弃。这样 tty 永远不会卡在写上，主端输出能持续被读走，
/// shell 得以排空，队列随之排空。
struct PendingInput {
    buf: [u8; 4096],
    len: usize,
    /// 连续 flush 失败轮数（写不出去就丢弃，见 flush）。
    stuck: u32,
}

/// 输入交付链路的五个计数（tty 内部）：
///   taken  从 kbdout 环取到的字节
///   pushed  进入待投递缓冲（行规程交付的行 / Raw 字节）
///   flushed 真正 write(pty master) 成功的字节
///   drops   缓冲满被丢弃的字节
///   partial flush 没能全部写完的次数
/// 失败启动里这五个数一起看就能定位是"取到没交付""交付没写出去"还是"卡住"。
static IN_TAKEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static IN_PUSHED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static IN_FLUSHED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static IN_DROPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static IN_PARTIAL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

impl PendingInput {
    const fn new() -> Self {
        Self { buf: [0u8; 4096], len: 0, stuck: 0 }
    }
    fn push(&mut self, data: &[u8]) {
        let space = self.buf.len() - self.len;
        let n = data.len().min(space);
        self.buf[self.len..self.len + n].copy_from_slice(&data[..n]);
        self.len += n;
        IN_PUSHED.fetch_add(n as u64, core::sync::atomic::Ordering::Relaxed);
        if n < data.len() {
            IN_DROPS.fetch_add((data.len() - n) as u64, core::sync::atomic::Ordering::Relaxed);
        }
    }
    /// 尽力投递；返回 true 表示已全部写出。
    fn flush(&mut self, fd: i32) -> bool {
        let mut off = 0usize;
        while off < self.len {
            let n = unsafe {
                libc::write(
                    fd,
                    self.buf[off..self.len].as_ptr() as *const libc::c_void,
                    self.len - off,
                )
            };
            if n > 0 {
                off += n as usize;
            } else {
                break;
            }
        }
        if off > 0 {
            self.buf.copy_within(off..self.len, 0);
            self.len -= off;
            IN_FLUSHED.fetch_add(off as u64, core::sync::atomic::Ordering::Relaxed);
        }
        if self.len != 0 {
            IN_PARTIAL.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            // 有界：同一条待投递数据连续多轮写不出去（master 端被关/端口
            // 失效）就丢弃，绝不让 `len` 永久占住缓冲——否则之后所有输入
            // 都只堆积不投递，shell 再也收不到命令（0005 §12.81 现场：
            // 第一条 isotest 被 #PF 杀死后，后续命令连 fork 都不再发生）。
            self.stuck = self.stuck.saturating_add(1);
            if self.stuck >= 50 {
                IN_DROPS.fetch_add(self.len as u64, core::sync::atomic::Ordering::Relaxed);
                let msg = format!("[tty] pending drop len={} stuck={}\n", self.len, self.stuck);
                diag(msg.as_bytes());
                self.len = 0;
                self.stuck = 0;
            }
        } else {
            self.stuck = 0;
        }
        self.len == 0
    }
}

fn main() {
    if !libservice::require("tty") {
        std::process::exit(1);
    }
    let mut out = std::io::stdout();
    use std::io::Write as _;

    // 1. 等待 kbdout（keybdmgr 可能晚于本服务就绪）
    let mut ready = false;
    for _ in 0..500 {
        if kbdout_init() {
            ready = true;
            break;
        }
        nsleep(20);
    }
    if !ready {
        // 键盘驱动未就绪：保留警告（tty 仍继续，但无键盘输入）
        let _ = out.write_all(b"[tty] kbdout not ready\n");
        let _ = out.flush();
    }

    // 1.5 接入独立 console 服务(渲染/鼠标/选区/指针都在那里)。
    //     环未就绪则回退本进程 UCR,保证终端仍可用。
    let external = ext_init();
    if !external {
        let _ = out.write_all(b"[tty] console service absent, in-process UCR fallback\n");
        let _ = out.flush();
    }

    // 2. 分配控制台 pty（槽位 0，内核保证唯一）
    //    崩溃恢复：旧 tty 遗留时槽位 0 可能仍被旧 login 的 slave 占用
    //    （master_refs=0）；等旧 login 读 EOF 退出 → 槽位回收 → 重试。
    let mut path = [0u8; 64];
    let mut mfd = sys_pty_alloc(&mut path);
    if mfd < 0 {
        // 查槽位 0：master_refs>0 = 真被其他进程占用（双 tty 违规），不重试。
        let mut q = [0u8; 16 * 20];
        let qn = sys_pty_query(&mut q);
        let mut console_busy = false;
        if qn >= 20 {
            let mr = u32::from_le_bytes(q[12..16].try_into().unwrap());
            if mr > 0 {
                console_busy = true;
            }
        }
        if !console_busy {
            for _ in 0..100 {
                nsleep(100);
                mfd = sys_pty_alloc(&mut path);
                if mfd >= 0 {
                    break;
                }
            }
        }
        if mfd < 0 {
            let _ = writeln!(out, "[tty] pty alloc failed err={}", mfd);
            let _ = out.flush();
            exit(1);
        }
    }

    // 3. 解锁（默认 TIOCSPTLCK 上锁，open slave 需先解锁）
    let mut lock: i32 = 0;
    let rc = unsafe { libc::ioctl(mfd as i32, TIOCSPTLCK as libc::c_ulong, &mut lock as *mut i32) };
    if rc < 0 {
        let _ = writeln!(out, "[tty] unlock failed rc={}", rc);
        let _ = out.flush();
    }

    // 3.4 预热 CJK 字体并激活统一渲染器(拉丁+CJK 单管线)。字体装载
    //     开销已在两端压过:骨架 I/O 走文件窗口缓存,Io::copy 不再对
    //     "页已命中"的拷贝打 clock_gettime(装载期数万次,单 vCPU 下秒级)。
    //     激活失败(字体缺失/无 fb/归属被占)回退内核 Terminus console。
    //
    // 不再由本服务抬升调度策略：实时带/优先级是内核调度器的职责，用户态
    // 服务不该自己改调度类（0005 §12.93）。内核侧已有 FIFO 2 s 占用上限与
    // 唤醒优先级提升，启动延迟由调度器统一处理。
    // 诊断开关（0005 §12.33.6）：跳过 16 MiB 字体预热/接管，用来二分
    // "剩余崩溃是否只由这条最长路径触发"。由 /Config/system/environment.conf
    // 的 FORMA_NO_FONT=1 打开，默认关闭。
    //
    // 0005 §12.34（默认策略）：字体预热**默认推迟到登录后按需加载**
    // （console_render 的懒接管路径），只有显式 FORMA_FONT_WARM=1 才在
    // 启动窗口里做。原因：16 MiB OTF 的读盘是启动期最深/最长的内核路径，
    // 而"启动有概率无法登录"不应被一个纯显示优化拖着一起失败。
    //     外部 console 模式下渲染所有权归 console 服务,tty 绝不接管
    //     framebuffer(否则两边抢归属、鼠标指针失效)。
    let want_warm = !external
        && std::env::var_os("FORMA_FONT_WARM").is_some()
        && std::env::var_os("FORMA_NO_FONT").is_none();
    if want_warm {
        if unsafe { libsystem::api::font_warm() } == 1 {
            if unsafe { libsystem::api::console_activate() } != 1 {
                let _ = out.write_all(b"[tty] console activate failed, Terminus fallback\n");
                let _ = out.flush();
            }
        } else {
            let _ = out.write_all(b"[tty] CJK font unavailable, Terminus fallback\n");
            let _ = out.flush();
        }
    }
    // 调度策略由内核统一管理（0005 §12.93）：本服务不再调用
    // sched_setscheduler（内核也会拒绝非 root 的此类请求）。

    // 3.5 降权：tty 专用 uid（v1 单用户模型，见 docs tty-design §9 P3）。
    //     初始化（kbdout + console pty）已完成，后续仅用已打开 fd，
    //     kill 前台依赖内核"同会话可 kill"权限模型。
    //     顺序：先 gid 后 uid——特权 setuid 会整体替换三元组，之后
    //     非 root 身份无法再 setgid。
    if unsafe { libc::setgid(1000) } < 0 || unsafe { libc::setuid(1000) } < 0 {
        let _ = writeln!(out, "[tty] drop privilege failed");
        let _ = out.flush();
    }

    // 4. 主循环：输入（kbdout→行规程→master）+ 输出（master→ONLCR→串口）
    //    注意:本循环严禁向 stderr/串口打印诊断(会混入 shell 回显污染
    //    行内容);存活/流量观测一律走内核飞行环或 pmem 快照。
    let mut st = libtty::LineState::new();
    // 待投递输入（非阻塞）：见 PendingInput 的注释——绝不在写上阻塞。
    //
    // 注：曾把主端 mfd 也置 O_NONBLOCK（内核已支持 EAGAIN），但实测把
    // shfeat/sudo2 从稳定 PASS 变成必现超时——POLLIN 与 read 的就绪判据在
    // pty 上并不严格一致，"poll 说可读、read 给 EAGAIN"时输出就再也不渲染。
    // 结论：**不要**置位；pty 读阻塞这条风险交给内核 100ms 有界兜底。
    let mut pend = PendingInput::new();
    // stdin（服务管道/串口）是否仍可读。EOF/HUP 后必须停止把它放进
    // poll 集合:pipe 写端关闭时 poll 会永久返回 POLLIN|POLLHUP、
    // read 返回 0，主循环会 100% 空转（单核下把整机 CPU 吃光，是
    // 启动后"空闲仍满核 + 输入/命令秒级延迟"的根因）。kbdout 是
    // 独立输入源，不受影响。
    let mut stdin_open = true;
    // stdin 一旦读到 EOF/HUP 就**不能永久停用**：串口输入是 tty 的第二条
    // 一等输入源（调试台/自动化注入都走它），永久停用会让之后所有串口
    // 输入被静默吞掉（实测 harness 的串口兜底因此完全失效）。
    // 这里改成"暂停 ~500ms（50 轮 × 10ms poll）再试"：既能避免 poll 永久
    // 就绪导致的空转，又能在对端恢复后重新启用。
    let mut stdin_skip_iters: u32 = 0;
    let mut last_ws = (0u16, 0u16);
    loop {
        if external {
            // 上一轮没进环的输出继续排;console 产生的输入(鼠标上报/
            // 粘贴/DSR 回复)交给 pty。
            staged!(52, { ext_flush_output() });
            staged!(53, { ext_drain_input(mfd as i32, &mut pend) });
        } else {
            // 回退模式:SGR/光标闪烁心跳由本进程 UCR 处理。
            let _ = unsafe { libsystem::api::console_blink() };
        }
        // 字号/网格变化 → 同步 pty winsize 并给前台进程组 SIGWINCH。
        sync_winsize(mfd as i32, &mut last_ws);
        // ---- 输出面：master 有数据就读（poll 阻塞，1ms 超时）----
        // 内核超时 poll 定时睡眠（不 spin）：无事件时线程进入 Blocked，
        // init 看门狗按"全阻塞"重置计数，不会误杀；键盘延迟 <= 1ms。
        // ---- 输入源轮询：master（login 输出）+ stdin（串口输入）----
        // stdin 与 kbdout 是同权输入源（串口直连 -serial stdio / 调试台）：
        // 串口字节同样走行规程（回显 / 信号字符 / canonical 整行交付）。
        let mut pfds = [
            libc::pollfd { fd: mfd as i32, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
        ];
        // 超时 10ms：poll 在数据到达时立即返回（输入延迟与超时无关），
        // 超时只决定空闲重查周期。曾用 1ms：单核下每秒 1000 次唤醒，
        // 每次系统调用/调度往返耗掉可观的唯一 CPU。
        // stdin 到期重试（见 stdin_skip_iters 注释）。
        if !stdin_open && stdin_skip_iters > 0 {
            stdin_skip_iters -= 1;
            if stdin_skip_iters == 0 {
                stdin_open = true;
            }
        }
        let nfds = if stdin_open { 2 } else { 1 };
        // 先把上一轮没投递完的输入尽力写出去（非阻塞，写不完就留着）。
        // **必须在 poll 之前**：这样 tty 绝不会卡在写上，主端输出能持续
        // 被读走，shell 才能排空 → 打破"tty 等 shell 读输入 / shell 等
        // tty 读输出"的双向管道互锁。
        if pend.len != 0 {
            staged!(51, { pend.flush(mfd as i32) });
        }
        let pr = staged!(1, { unsafe { libc::poll(pfds.as_mut_ptr(), nfds, 10) } });
        if pr > 0 && pfds[0].revents & (libc::POLLIN | 0x0010) != 0 {
            // POLLIN 或 POLLHUP(0x10)：读可用或对端全关（返回 0）
            let mut buf = [0u8; 1024];
            let n = staged!(2, {
                unsafe { libc::read(mfd as i32, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) }
            });
            if n > 0 {
                staged!(3, { out_transform_and_write(&buf[..n as usize]) });
                drain_console_replies(mfd as i32);
            }
        }
        if stdin_open && pr > 0 && pfds[1].revents & (libc::POLLIN | 0x0010) != 0 {
            // 串口输入：与 kbdout 同权，进行规程。
            let mut ibuf = [0u8; 128];
            let n = staged!(4, {
                unsafe { libc::read(0, ibuf.as_mut_ptr() as *mut libc::c_void, ibuf.len()) }
            });
            if n == 0 {
                // EOF/HUP：只暂停 ~500ms（不能永久停用，见上方注释）。
                diag(b"[tty] stdin EOF, pause 500ms\n");
                stdin_open = false;
                stdin_skip_iters = 50;
            } else if n < 0 {
                // EAGAIN（fd 已置 O_NONBLOCK）：本轮没数据，什么都不做。
                // 绝不能把 EAGAIN 当成 EOF——那会把串口输入反复停用 500ms。
            } else {
                sync_line_state(mfd as u32, &mut st);
                let mut sfilt = [0u8; 128];
                let sn = filter_keys(&ibuf[..n as usize], &mut sfilt, mfd as i32);
                for &ch in &sfilt[..sn] {
                    match libtty::tty_line_edit(ch, &mut st) {
                        libtty::LineEvent::Echo(op) => echo_write(op),
                        libtty::LineEvent::Line => {
                            echo_write(libtty::EchoOp::Newline);
                            let mut line = [0u8; libtty::LINE_MAX + 1];
                            line[..st.len].copy_from_slice(&st.buf[..st.len]);
                            line[st.len] = b'\n';
                            pend.push(&line[..st.len + 1]);
                            pend.flush(mfd as i32);
                            st.clear();
                        }
                        libtty::LineEvent::Signal(c) => {
                            let mut e = [0u8; 3];
                            e[0] = b'^';
                            e[1] = c ^ 0x40;
                            out_serial_gpu(&e[..2]);
                            let b = *b"\r\n";
                            out_serial_gpu(&b);
                            let sig = map_signal_char(c);
                            if let Some(sig) = sig {
                                let mut pgid: i32 = 0;
                                let rc = unsafe { libc::ioctl(mfd as i32, TIOCGPGRP as libc::c_ulong, &mut pgid as *mut i32) };
                                if rc >= 0 && pgid > 0 {
                                    let _ = unsafe { libc::kill(-(pgid as i32), sig as i32) };
                                }
                            }
                        }
                        libtty::LineEvent::RawByte(b) => {
                            let bb = [b];
                            let r = unsafe { libc::write(mfd as i32, bb.as_ptr() as *const libc::c_void, 1) };
                            if r != 1 {
                                let msg = format!("[tty] rawbyte drop b=0x{:02x} r={}\n", b, r);
                                diag(msg.as_bytes());
                            }
                        }
                        libtty::LineEvent::Ignore => {}
                    }
                }
            }
        }

        // ---- 输入面:kbdout(批量消费 + 回显合并)----
        // 回显合并:此前每字符一次 out_serial_gpu = 一次 fb_blit 系统调用 +
        // 一次同步 virtio-gpu flush(TCG 下单字符几十毫秒,是"打字一顿一顿"
        // 的主要成分)。同一个唤醒周期里排队的字节合成一次上屏。
        staged!(6, { sync_line_state(mfd as u32, &mut st) });
        let mut ebuf = [0u8; 512];
        let mut elen = 0usize;
        let mut kraw = [0u8; 256];
        let mut krawlen = 0usize;
        while krawlen < kraw.len() {
            let Some(ch) = kbd_char() else { break };
            IN_TAKEN.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            kraw[krawlen] = ch;
            krawlen += 1;
        }
        let mut kfilt = [0u8; 256];
        let kfn = filter_keys(&kraw[..krawlen], &mut kfilt, mfd as i32);
        for &ch in &kfilt[..kfn] {
            if ebuf.len() - elen < 3 {
                staged!(7, { out_serial_gpu(&ebuf[..elen]) });
                elen = 0;
            }
            match libtty::tty_line_edit(ch, &mut st) {
                libtty::LineEvent::Echo(op) => {
                    elen += echo_bytes(op, &mut ebuf[elen..]);
                }
                libtty::LineEvent::Line => {
                    // canonical 行结束:回显 CRLF + 交付整行(含 \n)
                    out_serial_gpu(&ebuf[..elen]);
                    elen = 0;
                    echo_write(libtty::EchoOp::Newline);
                    let mut line = [0u8; libtty::LINE_MAX + 1];
                    line[..st.len].copy_from_slice(&st.buf[..st.len]);
                    line[st.len] = b'\n';
                    pend.push(&line[..st.len + 1]);
                    pend.flush(mfd as i32);
                    st.clear();
                }
                libtty::LineEvent::Signal(c) => {
                    out_serial_gpu(&ebuf[..elen]);
                    elen = 0;
                    // 回显 ^X（ECHOCTL 语义的简化）
                    let mut e = [0u8; 3];
                    e[0] = b'^';
                    e[1] = c ^ 0x40;
                    out_serial_gpu(&e[..2]);
                    let b = *b"\r\n";
                    out_serial_gpu(&b);
                    // 信号字符杀前台进程组（P2 ^C/^\；P3 加 ^Z→SIGTSTP 作业控制）
                    let sig = map_signal_char(c);
                    if let Some(sig) = sig {
                        let mut pgid: i32 = 0;
                        let rc = unsafe { libc::ioctl(mfd as i32, TIOCGPGRP as libc::c_ulong, &mut pgid as *mut i32) };
                        if rc >= 0 && pgid > 0 {
                            // 组广播：内核 sys_kill 负 pid 语义
                            let _ = unsafe { libc::kill(-(pgid as i32), sig as i32) };
                        }
                    }
                }
                libtty::LineEvent::RawByte(b) => {
                    out_serial_gpu(&ebuf[..elen]);
                    elen = 0;
                    let bb = [b];
                    let r = unsafe { libc::write(mfd as i32, bb.as_ptr() as *const libc::c_void, 1) };
                    if r != 1 {
                        let msg = format!("[tty] rawbyte(kbd) drop b=0x{:02x} r={}\n", b, r);
                        diag(msg.as_bytes());
                    }
                }
                libtty::LineEvent::Ignore => {}
            }
        }
        if elen > 0 {
            out_serial_gpu(&ebuf[..elen]);
        }
        // 鼠标/选区/指针全部由 console 服务处理;tty 不接触 usbmouse。
        // 无键盘输入：直接回循环顶，poll 负责定时睡眠。
    }
}
