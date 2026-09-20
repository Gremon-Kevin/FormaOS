// src/core/klog.rs ??异步串口日志（klog??//
// 动机：serial_line 每次调用都同步轮询 ??UART，高频日志（缺 ??换 ??业务打点??// 会把内核路径拖到串口速度。本模块提 ??pending 环形缓冲??//   - klog::push(msg)： ??pending 缓冲（关中断，无锁序，可在任何上下文调用??//   - klog::drain()： ??pending 内容批量写串口（??PIT tick 周期性调用）
// 紧急路径（crash_dump / 进程终止 / 换入失败）仍 ?serial_line 同步写，
// 保 ??panic 现场不丢；普通日志（运行期诊断） ?klog_line 异步 ?//
// 并发模型 ?dmesg 相同：单核下用「关中断」保证写原子；中断上下文嵌套安 ??
// （pushfq 读 ??IF=0 ??cli 空操 ???恢 ??0）。不引入锁序（日志是叶子资源） ?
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
/// pending 输出缓冲：字节环。满时丢最旧（保最新信息） ?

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
        // 整行（含 \r\n）必须完整写入；空间不足时先丢最旧再试 ??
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
        // 追 ??\r\n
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
    /// 取出全部待写内容??`out`（返回字节数） ?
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
/// 异步日志： ??dmesg ring + pending 串口缓冲（不立即写， ?tick drain） ??/// 可在任何上下文调用（中断、持锁、启动早期），无堆分配 ??
    log_line_at(crate::dmesg::LOG_INFO, msg);
}

pub fn log_line_at(level: u8, msg: &str) {
/// 带级别的异步日志：dmesg ring 按原级别记录 + pending 串口缓冲??/// err.rs 的错 ?降 ??警告统一走这里，保 ??[err:…] 能在串口实时看到??
    crate::dmesg::log(level, msg);
    let flags = irq_save_cli();
    unsafe {
        (*PENDING.get()).push(msg);
    }
    irq_restore(flags);
}

pub fn drain() {
/// ??pending 内容批量写串口。由 PIT tick 周期性调用（time::tick 内） ?/// 不要在已持有串口??中断关闭过久的路径重复调用（drain 自身是同步串口写） ??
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

