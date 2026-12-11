// usbdrv — 用户态 USB 外设类驱动服务(HID 键盘/鼠标;devmgr,受 devmgr 管理)
//
// 分层契约(真机导向):xHCI 控制器 + MSC 大容量存储类驱动在内核(块层
// 直连,与 AHCI 同层);本服务只处理 USB 外设类:
//   HID — SYS_UDRV_HID_READ 取原始中断端点报表 → 解码(Set-1 差分)→
//         SYS_UDRV_INPUT_INJECT 注入内核输入路径
//   devmgr — 键盘/鼠标上线时 driver_register,主循环心跳,设备表
//         devmgr 可见
// 存储设备的登记/挂载与 AHCI 完全一致(存储注册表统一编号),不经本服务。

#![allow(dead_code, static_mut_refs, unused_variables, unused_imports)]

extern crate alloc;

mod kapi;

use kapi::klog;

// -----------------------------------------------------------------------
// devmgr 设备登记(devmgr 统一管理)
// -----------------------------------------------------------------------

const CLS_KEYBOARD: u32 = 1;
const CLS_MOUSE: u32 = 8;
const STATE_READY: u32 = 2;

static mut DEVICES: Option<Vec<(u32, [u8; 16])>> = None; // (slot, name)

fn devices() -> &'static mut Vec<(u32, [u8; 16])> {
    unsafe {
        let p = &raw mut DEVICES;
        if (*p).is_none() {
            *p = Some(Vec::new());
        }
        (*p).as_mut().unwrap()
    }
}

/// 幂等登记一台设备(Ready 状态,随后主循环心跳)。
fn ensure_device(name: &[u8], class: u32) {
    if devices().iter().any(|(_, n)| &n[..name.len()] == name) {
        return;
    }
    let mut z = [0u8; 16];
    z[..name.len()].copy_from_slice(name);
    let slot = unsafe { kapi::driver_register(z.as_ptr(), class) };
    if slot >= 0 {
        unsafe { kapi::driver_set_state(slot as u32, STATE_READY) };
        devices().push((slot as u32, z));
        klog("[usbdrv] device registered\n");
    }
}

fn heartbeat_all() {
    for (slot, _) in devices().iter() {
        unsafe { kapi::driver_heartbeat(*slot) };
    }
}

/// 注入键盘 scancode(Set-1,与内核 HID 相同语义)
pub fn kbd_inject(sc: u8) {
    KEYS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    // 诊断：注入的返回值。`input_inject` 从不阻塞，但可能被拒
    // （EPERM = 类驱动守卫、EINVAL/EFAULT）。此前不记录返回值，
    // 导致"键到了 usbdrv 却没到 compd"完全不可观测。
    let rc = unsafe { kapi::input_inject(1, &[sc]) };
    if rc == 0 {
        INJ_OK.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    } else {
        INJ_ERR.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        INJ_LAST.store(rc as u64, core::sync::atomic::Ordering::Relaxed);
    }
}

static INJ_OK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static INJ_ERR: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static INJ_LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

// -----------------------------------------------------------------------
// HID 键盘类驱动:usage → PS/2 set-1 scancode 解码 + 差分去抖
// (内核只进原始报表;解码/布局状态机在类侧)
// -----------------------------------------------------------------------

/// HID usage → PS/2 set-1 scancode。返回 (code, extended:e0 前缀)。
/// 表值按 IBM PS/2 set-1 权威表;曾凭记忆写错致字母互换(r→w/t→z)。
fn hid_to_ps2(u: u8) -> Option<(u8, bool)> {
    let c = |code: u8| Some((code, false));
    let e = |code: u8| Some((code, true));
    match u {
        0x04..=0x1D => {
            // a..z:PS/2 q=0x10..p=0x19,a=0x1E..l=0x26,z=0x2C..m=0x32
            const AZ: [u8; 26] = [
                0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24,
                0x25, 0x26, 0x32, 0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14,
                0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
            ];
            c(AZ[(u - 0x04) as usize])
        }
        0x1E..=0x27 => c(u - 0x1E + 0x02), // 1..0
        0x28 => c(0x1C),                   // Enter
        0x29 => c(0x01),                   // Esc
        0x2A => c(0x0E),                   // Backspace
        0x2B => c(0x0F),                   // Tab
        0x2C => c(0x39),                   // Space
        0x2D => c(0x0C),                   // -
        0x2E => c(0x0D),                   // =
        0x2F => c(0x1A),                   // [
        0x30 => c(0x1B),                   // ]
        0x31 => c(0x2B),                   // \
        0x33 => c(0x27),                   // ;
        0x34 => c(0x28),                   // '
        0x35 => c(0x29),                   // `
        0x36 => c(0x33),                   // ,
        0x37 => c(0x34),                   // .
        0x38 => c(0x35),                   // /
        0x39 => c(0x3A),                   // CapsLock
        0x3A..=0x43 => c(u - 0x3A + 0x3B), // F1-F10
        0x44 => c(0x57),                   // F11
        0x45 => c(0x58),                   // F12
        0x49 => e(0x52),                   // Insert
        0x4A => e(0x47),                   // Home
        0x4B => e(0x49),                   // PgUp
        0x4C => e(0x53),                   // Delete
        0x4D => e(0x4F),                   // End
        0x4E => e(0x51),                   // PgDn
        0x4F => e(0x4D),                   // →
        0x50 => e(0x4B),                   // ←
        0x51 => e(0x50),                   // ↓
        0x52 => e(0x48),                   // ↑
        0x53 => c(0x45),                   // NumLock
        0x54 => e(0x35),                   // KP /
        0x55 => c(0x37),                   // KP *
        0x56 => c(0x4A),                   // KP -
        0x57 => c(0x4E),                   // KP +
        0x58 => e(0x1C),                   // KP Enter
        0x59..=0x61 => c(u - 0x59 + 0x4F), // KP 1..9
        0x62 => c(0x52),                   // KP 0
        0x63 => c(0x53),                   // KP .
        _ => None,
    }
}

static mut KBD_PREV: [u8; 8] = [0; 8];

/// 输入链路在**类驱动侧**的两段计数：
///   收到几份 HID 报表 / 解出并注入了几个字节。
/// 与内核侧的 `[HID] pushed/pops`、`[IN] inject` 对不上时，就能判断丢在
/// "内核环→驱动"还是"驱动→注入"。
static REPORTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static KEYS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 按 kind 分类的报表数，以及"键盘报表差分后一个扫描码都没产生"的次数。
/// 用来区分"报表没来"与"报表来了但内容/差分没产出"。
static RPT_KBD: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static RPT_MOUSE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static KBD_ZERO: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// klog 一行 `prefix + 0xHEX`。
fn klog_hex(prefix: &str, v: u64) {
    let mut buf = [0u8; 48];
    let p = prefix.as_bytes();
    let mut n = p.len().min(40);
    buf[..n].copy_from_slice(&p[..n]);
    for i in (0..16).rev() {
        let d = ((v >> (i * 4)) & 0xF) as u8;
        buf[n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        n += 1;
        if n >= buf.len() - 2 {
            break;
        }
    }
    buf[n] = b'\n';
    n += 1;
    klog(core::str::from_utf8(&buf[..n]).unwrap_or("[usbdrv]\n"));
}

/// 键盘 boot 报表(8B:[mods,res,k1..k6])→ 与上次差分逐键注入。
/// 注:QEMU 挂 usb-kbd 后 send-key 只路由 USB HID;真机 USB 键盘同源。
fn kbd_class_report(data: &[u8; 8]) {
    // 修饰键:bit0..7 → lctrl,lshift,lalt,lgui,rctrl,rshift,ralt,rgui
    const MODS: [(u8, bool); 8] = [
        (0x1D, false), (0x2A, false), (0x38, false), (0x5B, true),
        (0x1D, true), (0x36, false), (0x38, true), (0x5C, true),
    ];
    let prev = unsafe { &*(&raw const KBD_PREV as *const [u8; 8]) };
    for (bit, &(code, ext)) in MODS.iter().enumerate() {
        let mask = 1u8 << bit;
        let now = data[0] & mask != 0;
        let was = prev[0] & mask != 0;
        if now == was {
            continue;
        }
        if ext {
            kbd_inject(0xE0);
        }
        kbd_inject(if now { code } else { code | 0x80 });
    }
    // 普通键槽 k1..k6(去 0 项;按下集合差分)
    for i in 2..8 {
        let u = data[i];
        if u == 0 || prev[2..8].contains(&u) {
            continue;
        }
        if let Some((code, ext)) = hid_to_ps2(u) {
            if ext {
                kbd_inject(0xE0);
            }
            kbd_inject(code);
        }
    }
    for u in prev.iter().take(8).skip(2) {
        if *u == 0 || data[2..8].contains(u) {
            continue;
        }
        if let Some((code, ext)) = hid_to_ps2(*u) {
            if ext {
                kbd_inject(0xE0);
            }
            kbd_inject(code | 0x80);
        }
    }
    unsafe { (&raw mut KBD_PREV).write_volatile(*data) };
}

/// HID 报表泵:内核 IRQ 环 → 类解码 → 注入。返回注入报表数。
fn hid_pump() -> u32 {
    let mut kind: u32 = 0;
    let mut buf = [0u8; 8];
    let mut n = 0u32;
    // "first HID report" 必须真正只打一次：以前它是 `hid_pump` 的局部变量，
    // 每次进入泵都重置，而多数调用只取到 1 份报表 → **每份报表都写一次串口**，
    // 串口是慢速阻塞设备，打字因此明显发卡。
    static FIRST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
    loop {
        let got = unsafe { kapi::hid_read(&mut kind, buf.as_mut_ptr()) };
        if got != 1 {
            return n;
        }
        if FIRST.swap(false, core::sync::atomic::Ordering::Relaxed) {
            klog("[usbdrv] first HID report\n");
        }
        let n_rep = REPORTS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
        if n_rep % 20 == 0 {
            klog_hex("[usbdrv] reports=", n_rep);
            klog_hex(
                "[usbdrv] keys=",
                KEYS.load(core::sync::atomic::Ordering::Relaxed),
            );
        }
        n += 1;
        match kind {
            1 => {
                RPT_KBD.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                let before = KEYS.load(core::sync::atomic::Ordering::Relaxed);
                ensure_device(b"usbkbd\0", CLS_KEYBOARD);
                kbd_class_report(&buf);
                if KEYS.load(core::sync::atomic::Ordering::Relaxed) == before {
                    KBD_ZERO.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                }
            }
            2 => {
                RPT_MOUSE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                // usb-tablet/真机绝对定位鼠标:[0]=按钮 [1..2]=X [3..4]=Y [5]=dz
                ensure_device(b"usbmouse\0", CLS_MOUSE);
                unsafe { kapi::input_inject(2, &buf) };
            }
            // 3 = boot 鼠标（相对）：报表 [0]=btn [1]=dx [2]=dy [3]=wheel。
            // 统一成内核"usbmouse"环的 8 字节记录，[7]=1 标记相对，
            // 消费者（compd）据此走"累加"而不是"绝对映射"——同一张环、
            // 同一个消费者，不为相对设备另开一条通道。
            3 => {
                RPT_MOUSE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                let mut rec = [0u8; 8];
                rec[0] = buf[0]; // 按钮
                rec[1] = buf[1]; // dx(i8，原样带符号)
                rec[2] = buf[2]; // dy(i8)
                rec[3] = buf[3]; // 滚轮 dz(i8) —— 设备真的有，不是 0
                rec[7] = 1; // 相对标记
                ensure_device(b"usbmouse\0", CLS_MOUSE);
                unsafe { kapi::input_inject(2, &rec) };
            }
            _ => {}
        }
    }
}

fn main() {
    if !libservice::require("usbdrv") {
        std::process::exit(1);
    }
    // 类能力（macOS DriverKit 风格）：devmgr 启动时授予 HID 消费面，本进程
    // claim 之后才能读报表/注入输入。devmgr 可能稍晚，短暂重试。
    let mut claimed = false;
    for _ in 0..200 {
        if unsafe { kapi::device_claim(abi::udrv::AUTHORITY_HID) } == 0 {
            claimed = true;
            break;
        }
        kapi::sleep_ms(10);
    }
    if !claimed {
        klog("[usbdrv] HID capability not granted, refusing to start\n");
        std::process::exit(1);
    }
    klog(&alloc::format!(
        "[usbdrv] service uid={}\n",
        unsafe { libc::geteuid() }
    ));
    // 启动归因遥测:main 进入时刻(墙内单调钟;dbg 串口)。
    {
        let ms = kapi::now_ns() / 1_000_000;
        let mut line = [0u8; 40];
        let p = b"[usbdrv] main t=";
        let mut i = 0usize;
        while i < p.len() {
            line[i] = p[i];
            i += 1;
        }
        let mut digits = [0u8; 20];
        let mut dn = 0usize;
        let mut n = ms;
        loop {
            digits[dn] = b'0' + (n % 10) as u8;
            dn += 1;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        while dn > 0 {
            dn -= 1;
            line[i] = digits[dn];
            i += 1;
        }
        line[i] = b'm';
        line[i + 1] = b's';
        line[i + 2] = b'\n';
        i += 3;
        klog(core::str::from_utf8(&line[..i]).unwrap_or("[usbdrv] main\n"));
    }
    klog("[usbdrv] starting (HID class; storage in kernel)\n");
    // 心跳：每 3 s 打一次链路两段计数。失败启动时能直接看出停在
    // "一份报表都没收到"还是"收到了但没注入"。
    let mut last_beat = kapi::now_ns();
    loop {
        // 阻塞式报表泵:hid_read 空手时在内核阻塞(IRQ 灌入报表即唤醒,
        // 100ms 兜底重查心跳),驱动零轮询零 CPU;心跳/devmgr 心跳由兜底
        // 唤醒路径顺带驱动(每 100ms 至少一轮)。
        hid_pump();
        heartbeat_all();
        let now = kapi::now_ns();
        if now.saturating_sub(last_beat) > 3_000_000_000 {
            last_beat = now;
            klog_hex(
                "[usbdrv] beat rep=",
                REPORTS.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat keys=",
                KEYS.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat kbd=",
                RPT_KBD.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat mouse=",
                RPT_MOUSE.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat zero=",
                KBD_ZERO.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat injok=",
                INJ_OK.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat injerr=",
                INJ_ERR.load(core::sync::atomic::Ordering::Relaxed),
            );
            klog_hex(
                "[usbdrv] beat injrc=",
                INJ_LAST.load(core::sync::atomic::Ordering::Relaxed),
            );
        }
    }
}
