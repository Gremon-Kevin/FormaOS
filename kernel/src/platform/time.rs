// src/time.rs — System time: PIT tick counter + CMOS RTC read
//
// PIT channel 0 is programmed for 100 Hz (divisor 11932).
// Each IRQ0 increments TICKS (10 ms resolution).
//
// CMOS RTC gives wall-clock time (BCD → binary) at boot.

use crate::io::{inb, outb};
use core::sync::atomic::{AtomicU64, Ordering};

// -----------------------------------------------------------------------
// PIT
// -----------------------------------------------------------------------
const PIT_CH0_DATA: u16 = 0x40;
const PIT_CMD: u16 = 0x43;
const PIT_HZ: u32 = 100; // 100 ticks/sec
const PIT_DIVISOR: u16 = (1193182 / PIT_HZ as u32) as u16; // 11931

static TICKS: AtomicU64 = AtomicU64::new(0);
/// PIT tick at the moment init_pit() was called.  Used to compute the
/// [BOOT] → enter_user elapsed time as a performance baseline.
static BOOT_START_TICK: AtomicU64 = AtomicU64::new(0);

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Record the current tick as the start of the boot sequence.
/// Call once immediately after init_pit().
pub fn boot_start() {
    BOOT_START_TICK.store(TICKS.load(Ordering::Relaxed), Ordering::Relaxed);
}

/// Ticks elapsed since boot_start().
pub fn ticks_since_boot_start() -> u64 {
    let now = TICKS.load(Ordering::Relaxed);
    let start = BOOT_START_TICK.load(Ordering::Relaxed);
    now.saturating_sub(start)
}

/// Called from IRQ0 handler every 10 ms.
pub fn tick() {
    // PIT 与 LAPIC one-shot 都会调到这里（两个源各自 ~100Hz）。用 5ms 最小
    // 间隔把 `TICKS` 锁在 **100Hz**：否则墙钟/配额会以 2 倍速前进，时间片减半。
    static LAST_TICK_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let now = now_ns();
    let last = LAST_TICK_NS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < 5_000_000 {
        return;
    }
    LAST_TICK_NS.store(now, Ordering::Relaxed);
    TICKS.fetch_add(1, Ordering::Relaxed);
    // 每 10 tick（100ms）把 klog pending 缓冲批量刷到串口。
    // 高频日志不再逐行同步阻塞内核路径；紧急日志仍走 serial_line 直出。
    if TICKS.load(Ordering::Relaxed) % 10 == 0 {
        crate::klog::drain();
    }
    // 周期页表完整性审计(取证):每秒一轮,零锁零分配,详见 vmm_audit.rs。
    crate::vmm::audit::timer_tick_audit();
}

/// Milliseconds since boot.
pub fn millis() -> u64 {
    ticks() * (1000 / PIT_HZ as u64)
}

/// Seconds since boot.
pub fn seconds() -> u64 {
    ticks() / PIT_HZ as u64
}

pub fn init_pit() {
    unsafe {
        // Command: channel 0, lobyte/hibyte, rate generator (mode 2)
        outb(PIT_CMD, 0x34);
        outb(PIT_CH0_DATA, (PIT_DIVISOR & 0xFF) as u8);
        outb(PIT_CH0_DATA, (PIT_DIVISOR >> 8) as u8);
    }
}

// -----------------------------------------------------------------------
// TSC 高精度单调时钟（P6 tickless：BSP/AP 共用）
// -----------------------------------------------------------------------
static TSC_FREQ: AtomicU64 = AtomicU64::new(0);
const DEFAULT_FREQ_HZ: u64 = 1_000_000_000;

#[inline]
pub fn rdtsc() -> u64 {
    let hi: u32;
    let lo: u32;
    unsafe {
        core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
    }
    ((hi as u64) << 32) | lo as u64
}

/// PIT channel0 计数器 latch 读取（当前递减值）。
fn pit_latch() -> u16 {
    unsafe {
        outb(PIT_CMD, 0x00); // channel 0, latch
        let lo = inb(PIT_CH0_DATA);
        let hi = inb(PIT_CH0_DATA);
        (lo as u16) | ((hi as u16) << 8)
    }
}

/// PIT mode-2 计数器到 0 即重装回 DIVISOR：latch 对 (p0>p1) 只是「采样
/// 未跨重装点」的巧合。p0 落在周期尾段（剩余计数 < 等待窗 5000）时，
/// 等待窗必然跨过重装点，p0−p1 在 u64 上环绕成 ~2^64 巨值 → 循环立即
/// 退出 → freq = d_tsc×1193182/巨值 ≈ 0 → "out of range" → 1GHz 兜底。
/// 命中率 = 5000/11931 ≈ 42% 每次启动，全系统睡眠/死线/单调钟失真。
///
/// 修法：恒等式 p1 ≡ p0 − elapsed (mod DIVISOR) → 真实经过计数 =
/// (p0−p1) mod DIVISOR（窗口 < 一个周期 11931 counts ≈ 10ms，模值唯一
/// 且随真实经过单调增长，不会假突破）。
fn pit_elapsed_counts(p0: u64, p1: u64) -> u64 {
    ((p0 as i32 - p1 as i32).rem_euclid(PIT_DIVISOR as i32)) as u64
}

/// 用 PIT 100Hz 模式的递减计数校准 TSC 频率：忙等计数差 ≥5000（≈42ms），
/// freq = Δtsc × 1193182 / Δpit。必须在 AP 启动前、单核下调用。
/// 校准失败/越界时降级到默认 1 GHz 估算并上报 err 模块。
pub fn calibrate_tsc() {
    let t0 = rdtsc();
    let p0 = pit_latch() as u64;
    let mut p1;
    loop {
        p1 = pit_latch() as u64;
        if pit_elapsed_counts(p0, p1) >= 5000 {
            break;
        }
        unsafe {
            core::arch::asm!("pause", options(nomem, nostack));
        }
    }
    let t1 = rdtsc();
    let d_pit = pit_elapsed_counts(p0, p1);
    let d_tsc = t1.wrapping_sub(t0);
    // TCG 下 rdtsc 与 PIT 推进率可能解耦（rdtsc 疑似按指令吞吐推进）；
    // d_pit 是真实时窗（≈4.2ms），freq 偏高即坐实。零增量走 err::degrade。
    if d_pit == 0 || d_tsc == 0 {
        crate::err::degrade(
            crate::err::Code::ClkTscCalib,
            "TSC calibration failed (zero delta), using 1.0 GHz estimate",
        );
        TSC_FREQ.store(DEFAULT_FREQ_HZ, Ordering::Relaxed);
        return;
    }
    let freq = d_tsc * 1_193_182 / d_pit;
    if !(100_000_000..=10_000_000_000).contains(&freq) {
        crate::err::degrade(
            crate::err::Code::ClkTscCalib,
            "TSC calibration out of range, using 1.0 GHz estimate",
        );
        TSC_FREQ.store(DEFAULT_FREQ_HZ, Ordering::Relaxed);
        return;
    }
    TSC_FREQ.store(freq, Ordering::Relaxed);
}

pub fn tsc_freq_hz() -> u64 {
    let f = TSC_FREQ.load(Ordering::Relaxed);
    if f == 0 {
        DEFAULT_FREQ_HZ
    } else {
        f
    }
}

/// 单调纳秒时间：TSC 校准后走 rdtsc；未校准（早期）回退 PIT tick 估算。
/// 用作 hrtimer deadline、clock_gettime(CLOCK_MONOTONIC) 与 tickless 重臂。
///
/// 单调夹逼:TSC 频率是启动期估算(校准失败回退 1GHz),f==0 早期路径
/// 与 TSC 域之间的切换可能产生回跳;定时器堆/sleep_until 全以本函数
/// 的值为域,回跳会让已注册的 deadline "永不到期"(睡眠唤醒丢失)。
/// 夹逼只许前进,回跳一律吞掉并返回历史最大值。
static LAST_MONO_NS: AtomicU64 = AtomicU64::new(0);

pub fn now_ns() -> u64 {
    let ns = {
        let f = TSC_FREQ.load(Ordering::Relaxed);
        if f == 0 {
            ticks().saturating_mul(10_000_000)
        } else {
            let t = rdtsc();
            // 纯 64 位换算（避免 __udivti3：内核无 128 位除法符号）：
            //   ns = t*1e9/f = (t/f)*1e9 + (t%f)*1e9/f
            // 余项用 (rem/1000)*1e9/(f/1000) 计算，中间值 ≤ f*1e6 < 1e16 不溢出，
            // 舍入误差在纳秒级。
            let sec_part = (t / f).saturating_mul(1_000_000_000);
            let rem = t % f;
            let rem_part = {
                // `f/1000` 可能为 0（TSC_FREQ 异常/被写坏）：直接除会 panic
                // （现场 `platform/time.rs:192 divide by zero`）。退化分支里
                // rem < f < 1000，rem*1e9 < 1e12 不溢出。
                let fk = f / 1000;
                if fk == 0 {
                    rem.saturating_mul(1_000_000_000) / f
                } else {
                    ((rem / 1000).saturating_mul(1_000_000_000)) / fk
                }
            };
            sec_part.saturating_add(rem_part)
        }
    };
    let prev = LAST_MONO_NS.fetch_max(ns, Ordering::AcqRel);
    if ns > prev {
        ns
    } else {
        prev
    }
}

/// tick 计数死线 → 单调 ns 死线。定时器堆/sleep_until 统一 ns 单位
/// (pop_due(now_ns) 比较)——裸 tick 计数当死线会永远 ≤ now_ns,
/// 即"下一 tick 立刻到期",睡眠精度全废。
pub fn deadline_ns_from_ticks(dl: u64) -> u64 {
    now_ns().saturating_add(dl.saturating_sub(ticks()).saturating_mul(10_000_000))
}

/// boot_start 起的纳秒数（事件耗时/性能基线）。
pub fn ns_since_boot_start() -> u64 {
    now_ns().saturating_sub(BOOT_START_TICK.load(Ordering::Relaxed).saturating_mul(10_000_000))
}

// -----------------------------------------------------------------------
// CMOS RTC
// -----------------------------------------------------------------------
const CMOS_ADDR: u16 = 0x70;
const CMOS_DATA: u16 = 0x71;

fn cmos_read(reg: u8) -> u8 {
    unsafe {
        outb(CMOS_ADDR, reg);
        inb(CMOS_DATA)
    }
}

fn bcd(v: u8) -> u8 {
    (v & 0xF) + ((v >> 4) * 10)
}

#[derive(Clone, Copy, Debug)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl DateTime {
    pub fn read() -> Self {
        // 读前等 UIP 清零,读【后】再复检:只查读前不够——7 个寄存器读到
        // 一半发生更新,日期与时间就会混跨两秒(月末甚至混两个日期)。
        // 复检不一致就整体重读(最多 8 次,之后接受现状)。
        for _ in 0..8 {
            while cmos_read(0x0A) & 0x80 != 0 {}
            let dt = Self::read_regs();
            if cmos_read(0x0A) & 0x80 == 0 {
                return dt;
            }
        }
        Self::read_regs()
    }

    fn read_regs() -> Self {
        let status_b = cmos_read(0x0B);
        let is_bcd = status_b & 0x04 == 0;
        let is_12h = status_b & 0x02 == 0;

        let raw_s = cmos_read(0x00);
        let raw_m = cmos_read(0x02);
        let raw_h = cmos_read(0x04);
        let raw_d = cmos_read(0x07);
        let raw_mo = cmos_read(0x08);
        let raw_y = cmos_read(0x09);
        let raw_c = cmos_read(0x32); // century (may be 0)

        let (s, m, d, mo, y, c) = if is_bcd {
            (
                bcd(raw_s),
                bcd(raw_m),
                bcd(raw_d),
                bcd(raw_mo),
                bcd(raw_y),
                bcd(raw_c),
            )
        } else {
            (raw_s, raw_m, raw_d, raw_mo, raw_y, raw_c)
        };

        // 时:24h 模式下小时寄存器**也是 BCD**（0x22 表示 22 点），以前只在
        // 12h 分支里转成二进制，24h 分支把 0x22 当十进制 34 读、再被
        // `h.min(23)` 夹成 23 —— 屏上时钟整整快 1 小时。两条分支都转 BCD。
        let h = if is_12h {
            let pm = raw_h & 0x80 != 0;
            let v = if is_bcd { bcd(raw_h & 0x7F) } else { raw_h & 0x7F };
            if pm {
                if v == 12 {
                    12
                } else {
                    v + 12
                }
            } else if v == 12 {
                0
            } else {
                v
            }
        } else if is_bcd {
            bcd(raw_h)
        } else {
            raw_h
        };

        // 防垃圾世纪寄存器:不少固件/虚拟机把 0x32 留成随机值（QEMU 上实测
        // 读到过 0x32 → bcd 32 → 屏上"3238 年 12 月 11 日"）。只接受
        // 19/20/21 世纪，其余按年寄存器做 70 年窗口推断。
        let year = if (19..=21).contains(&c) {
            c as u16 * 100 + y as u16
        } else if y >= 70 {
            1900 + y as u16
        } else {
            2000 + y as u16
        };

        // 防垃圾寄存器:month 直接当数组下标用(0 会下溢 panic),
        // 其余字段越界会让 epoch 换算溢出。统一夹到合法范围。
        DateTime {
            year: if year < 1970 { 1970 } else { year },
            month: mo.clamp(1, 12),
            day: d.clamp(1, 31),
            hour: h.min(23),
            minute: m.min(59),
            second: s.min(59),
        }
    }
}

// -----------------------------------------------------------------------
// Wall-clock epoch seconds (CMOS RTC → Unix time, UTC)
// -----------------------------------------------------------------------
fn is_leap_year(year: u16) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Unix seconds from the CMOS RTC. Used for CLOCK_REALTIME and for
/// stamping newly created filesystem nodes.
pub fn realtime_secs() -> u64 {
    const MONTH_DAYS: [u16; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

    let dt = DateTime::read();
    let mut days = 0u64;
    let mut year = 1970u16;
    while year < dt.year {
        days += if is_leap_year(year) { 366 } else { 365 };
        year += 1;
    }
    // month 用作数组下标:read() 已夹到 1..=12,这里再兜一次底。
    let month = dt.month.clamp(1, 12);
    for month in 1..month {
        days += MONTH_DAYS[(month - 1) as usize] as u64;
        if month == 2 && is_leap_year(dt.year) {
            days += 1;
        }
    }
    days += dt.day.saturating_sub(1) as u64;
    days * 86_400 + dt.hour as u64 * 3_600 + dt.minute as u64 * 60 + dt.second as u64
}

// -----------------------------------------------------------------------
// CLOCK_REALTIME 锚定插值(存量修复)
// -----------------------------------------------------------------------
// 此前 sys_clock_gettime 的 tv_sec 取 RTC 整秒、tv_nsec 取 TSC 单调纳秒——
// 两钟独立走秒:每个 RTC 秒内显示时间爬完再回跳最多 1s,跨回跳点的
// elapsed 为负(poll 超时、make 时间戳全错)。
//
// 锚 = (RTC 整秒, 读到它的 PIT 毫秒)。插值**只用 PIT**：
//   - PIT 100Hz 的频率是真时间（与 RTC 同源），TSC 在 TCG 下会按指令吞吐
//     推进、频率估多少倍就有多少倍误差——旧实现拿 TSC 插值，实测把墙钟
//     跑成 ~70 倍速，一分钟能在半秒内走完，再被"偏离 >2s 就重锚"拽回
//     CMOS，肉眼就是**分钟回退**；
//   - 亚秒封顶 999ms：PIT 快于 CMOS 时停在这一秒末尾等 CMOS 换秒，绝不
//     越过下一秒再回跳（单调、不回退）。
static RTC_ANCHOR_SEC: AtomicU64 = AtomicU64::new(0);
static RTC_ANCHOR_MS: AtomicU64 = AtomicU64::new(0);

/// 墙钟(UTC Unix 秒 + 当秒内纳秒),CLOCK_REALTIME 用。
pub fn realtime_now() -> (u64, u64) {
    let now_ms = millis();
    let anchor_sec = RTC_ANCHOR_SEC.load(Ordering::Relaxed);
    let anchor_ms = RTC_ANCHOR_MS.load(Ordering::Relaxed);
    if anchor_ms == 0 {
        let rtc = realtime_secs();
        RTC_ANCHOR_SEC.store(rtc, Ordering::Relaxed);
        RTC_ANCHOR_MS.store(now_ms.max(1), Ordering::Relaxed);
        return (rtc, 0);
    }
    let elapsed_ms = now_ms.saturating_sub(anchor_ms);
    // 走过 1.5s PIT 说明 CMOS 该换秒了：重读 RTC 重锚（顺带吸收挂起/校时）。
    if elapsed_ms >= 1500 {
        let rtc = realtime_secs();
        RTC_ANCHOR_SEC.store(rtc, Ordering::Relaxed);
        RTC_ANCHOR_MS.store(now_ms, Ordering::Relaxed);
        return (rtc, 0);
    }
    let sub = elapsed_ms.saturating_mul(1_000_000).min(999_999_999);
    (anchor_sec, sub)
}

// -----------------------------------------------------------------------
// Uptime string helper
// -----------------------------------------------------------------------
pub fn fmt_uptime(buf: &mut [u8; 32]) -> usize {
    let s = seconds();
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let ss = s % 60;
    let bytes = format_u64(h, &mut buf[0..]);
    buf[bytes] = b'h';
    buf[bytes + 1] = b' ';
    let b2 = format_u64(m, &mut buf[bytes + 2..]);
    buf[bytes + 2 + b2] = b'm';
    buf[bytes + 2 + b2 + 1] = b' ';
    let b3 = format_u64(ss, &mut buf[bytes + 2 + b2 + 2..]);
    buf[bytes + 2 + b2 + 2 + b3] = b's';
    bytes + 2 + b2 + 2 + b3 + 1
}

fn format_u64(mut n: u64, buf: &mut [u8]) -> usize {
    if buf.is_empty() {
        return 0;
    }
    if n == 0 {
        buf[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 20];
    let mut i = 0usize;
    while n > 0 {
        tmp[i] = (n % 10) as u8 + b'0';
        n /= 10;
        i += 1;
    }
    for j in 0..i {
        buf[j] = tmp[i - 1 - j];
    }
    i
}
