// src/core/err.rs — FormaOS 错误降级框架（P6）。
// 内核错误统一走本模块：report/degrade/warn，禁止散落字符串。错误码集中枚举，
//   便于 grep、脚本统计与用户态诊断。
// 用法：
//   report/degrade 写入 dmesg ring（LOG_ERR/WARN/NOTICE，经 klog 每 100ms
//   批量刷新到串口，用户态 syslog(103) 读取。格式统一：
//     [err:<TAG>] <msg>

use crate::dmesg;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
/// 集中定义的内核错误码。新增时必须同步 tag_of()。
pub enum Code {
    ClkTscCalib,
    /// 时钟：TSC 校准失败（无 delta / 频率异常）。
    /// 时钟：本核 APIC timer 不可用（校准或装载失败）。
    ClkApicTimer,
    /// 时钟：APIC one-shot 不可用时降级到 PIT 固定 tick。
    ClkPitFallback,
    /// 时钟：定时器槽 deadline 溢出 / 非法参数。
    ClkTimerInvalid,
    IrqIoapicMissing,
    /// 驱动：AHCI HBA 与 IOAPIC 初始化异常。
    /// 驱动：AHCI APIC 中断投递失败。
    IrqIoapicRoute,
    /// 涓柇锛?259 灞忚斀澶辫??
    IrqPicMask,
    /// 涓柇锛欼OAPIC 寮曡剼宸茶鍗犵??
    IrqPinBusy,
    /// SMP锛欰P 涓婄嚎瓒呮 ??
    SmpApTimeout,
    /// SMP：亲和或指定了不存在的 CPU。
    SmpAffinityCpu,
    /// SMP：线程迁移失败（目标队列不可用）。
    SmpMigrate,
    /// 绾跨▼锛歝lone 澶辫 ?
    ThreadClone,
    /// 线程：TLS 分配失败。
    TlsAlloc,
    /// 安全：CPU 不支持 SMEP。
    SecSmepUnavail,
    /// 安全：CPU 不支持 SMAP。
    SecSmapUnavail,
    /// 安全：CPU 不支持 NXE（页不可执行位）。
    SecNxUnavail,
    /// 安全：Protect 位冲突（用户可写内核页）。
    SecMprotectInvalid,
    /// 驱动：IDE 通道异常。
    ExcDe,
    /// 异常：NM 设备不可用（FPU 惰性恢复异常路径）。
    ExcNm,
    /// 寮傚父锛?DB 璋冭 ?
    ExcDb,
    /// 寮傚父锛?NMI 涓嶅彲灞忚斀涓??
    ExcNmi,
    /// 异常：BP 断点。
    ExcBp,
    /// 寮傚父锛?OF 婧㈠??
    ExcOf,
    /// 寮傚父锛?BR 杈圭晫瓒婄 ??
    ExcBr,
    /// 寮傚父锛?UD 闈炴硶鎸囦 ??
    ExcUd,
    /// 寮傚父锛?DF 鍙岄噸鏁呴 ??
    ExcDf,
    /// 驱动：TS 任务段切换异常（TSS）。
    ExcTs,
    /// 寮傚父锛?NP 娈典笉瀛樺 ?
    ExcNp,
    /// 驱动：SS 栈段异常。
    ExcSs,
    ExcGp,
    /// 寮傚父锛?GP 閫氱敤淇濇姢锛堝 ?ring-3 闈炴硶璁块棶 ?
    ExcPf,
    // 驱动：PF 写监控 ring-3（用户态写监控）。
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

const MAX_MSG: usize = 180; // dmesg 单条上限 192B，扣除前缀剩余可用长度。

pub fn report(code: Code, msg: &str) {
/// 降级补全：写 dmesg `[err:<TAG>] <msg>`，级别 LOG_ERR；调用方未指定级别时按 ERR 处理，保证不静默。
    emit(dmesg::LOG_ERR, code, msg);
}

pub fn degrade(code: Code, msg: &str) {
/// 闄嶇骇璺緞锛氱骇 ??LOG_WARN锛岃涔夈€屽洖閫€鍙敤銆嶃€?
    emit(dmesg::LOG_WARN, code, msg);
}

pub fn warn(code: Code, msg: &str) {
/// 非致命报告：级 LOG_NOTICE。
    emit(dmesg::LOG_NOTICE, code, msg);
}

fn emit(level: u8, code: Code, msg: &str) {
    // 结构化镜像：文本仍由 dmesg 输出（人读），同时在统一中枢里留一条
    // 有域/码/长度的记录，便于崩溃后按时间线排查（AGENTS.md 单一职责：
    // 文本→dmesg，结构化→diag，这里只是同一事件的两面，不是两套来源）。
    crate::diag::record(
        crate::diag::Domain::Diag,
        code as u16,
        level as u64,
        msg.len() as u64,
        0,
    );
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
    // dmesg ring（syslog 103 可读）的串口同步直写：错误/降级低频时必须实时可见，不依赖 tick 异步 drain（异常/进程终止上下文可能 tick 时序不可靠）。
    crate::idt::serial_line(text);
}
