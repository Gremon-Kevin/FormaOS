// src/modules/driver/kbdout.rs — 键盘驱动数据面(内核态设备)
//
// 架构(D4:keybdmgr 终结,键盘=devmgr 管理的普通设备):
//   IRQ1 → 内核解码(keyboard::decode,带 shift/caps/ctrl/e0 状态)
//        → 解码字节流写 "kbdout" 共享环(内核创建,devmgr 设备视图)
//        → tty 直读(布局与旧 keybdmgr 版本一致:head@0 tail@4 cap@8 data@16)
//
// keybdmgr 已删除:键盘是 devmgr 管理的设备(ps2kbd,kernel=1),解码在
// 内核驱动内完成,不再有独立用户态键盘进程。
//
// 布局注:head=消费者(tty)推进,tail=生产者(内核)推进;cap=2048(2 的幂)。

use crate::sync::SpinLock;

static KBD_FRAME: SpinLock<u64> = SpinLock::new(0);
static KBD_SHM: SpinLock<u64> = SpinLock::new(0);

const HEADER: usize = 16;
const KBD_BUF_SIZE: usize = 2048;

/// 面向行规程的字节输出(与旧 keybdmgr emit 一致:VT100 序列逐字节)。
fn emit_bytes(frame: u64, data: &[u8]) {
    let ptr = frame as *mut u8;
    unsafe {
        let mut tail = core::ptr::read_volatile((ptr as *const u32).add(1));
        let head = core::ptr::read_volatile(ptr as *const u32);
        for &b in data {
            let next = (tail + 1) & (KBD_BUF_SIZE as u32 - 1);
            if next == head {
                return; // 满,丢弃(tty 消费慢时避免覆盖)
            }
            core::ptr::write_volatile(
                ptr.add(HEADER + (tail & (KBD_BUF_SIZE as u32 - 1)) as usize),
                b,
            );
            tail = next;
        }
        core::ptr::write_volatile((ptr as *mut u32).add(1), tail);
    }
}

/// IRQ 上下文:消费一个原始 scancode,内核解码后写 kbdout 环。
pub fn feed(sc: u8) {
    let frame = *KBD_FRAME.lock();
    if frame == 0 {
        return;
    }
    let Some(ev) = crate::keyboard::decode(sc) else { return };
    // 字节输出缓冲(单事件最多 4 字节:Delete/PageUp/Down 的 VT100 序列)
    let mut out = [0u8; 8];
    let mut n = 0usize;
    use crate::keyboard::KeyEvent;
    match ev {
        KeyEvent::Char(ch) => {
            out[0] = ch;
            n = 1;
        }
        KeyEvent::Escape => {
            out[0] = 0x1b;
            n = 1;
        }
        KeyEvent::ArrowUp => {
            out[..3].copy_from_slice(b"\x1b[A");
            n = 3;
        }
        KeyEvent::ArrowDown => {
            out[..3].copy_from_slice(b"\x1b[B");
            n = 3;
        }
        KeyEvent::ArrowRight => {
            out[..3].copy_from_slice(b"\x1b[C");
            n = 3;
        }
        KeyEvent::ArrowLeft => {
            out[..3].copy_from_slice(b"\x1b[D");
            n = 3;
        }
        KeyEvent::Home => {
            out[..3].copy_from_slice(b"\x1b[H");
            n = 3;
        }
        KeyEvent::End => {
            out[..3].copy_from_slice(b"\x1b[F");
            n = 3;
        }
        KeyEvent::Delete => {
            out[..4].copy_from_slice(b"\x1b[3~");
            n = 4;
        }
        KeyEvent::PageUp => {
            out[..4].copy_from_slice(b"\x1b[5~");
            n = 4;
        }
        KeyEvent::PageDown => {
            out[..4].copy_from_slice(b"\x1b[6~");
            n = 4;
        }
        KeyEvent::CtrlChar(c) => {
            out[0] = c - b'a' + 1;
            n = 1;
        }
        KeyEvent::Unknown => {}
    }
    if n > 0 {
        emit_bytes(frame, &out[..n]);
        crate::syscall::wake_stdin_readers();
    }
}

/// boot 时创建 "kbdout" 共享环(tty 按名 lookup+attach,与旧协议一致)。
pub fn init() {
    let Some(frame) = crate::pmm::alloc_frame_below(0x4000_0000) else {
        crate::idt::serial_line("[kbdout] no low frame");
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
    crate::vmm::anon_shm_name_register(shm, b"kbdout");
    *KBD_SHM.lock() = shm;
    let ptr = frame as *mut u8;
    // 低 1GiB 恒等映射:IRQ 上下文直访物理地址,不经 phys_win。
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        *(ptr.add(8) as *mut u32) = KBD_BUF_SIZE as u32;
    }
    *KBD_FRAME.lock() = frame;
    crate::idt::serial_line("[kbdout] kernel keyboard device ready");
}

/// 时钟 tick 里的键盘兜底轮询:IRQ1 边沿在长 IF 关窗(大进程 exec/exit)
/// 可能被吞,8042 输出缓冲挂着字节无人取。此处循环排空全部待读字节
/// (硬件队列顺序=注入顺序,顺序保序),保证键盘不丢键。
/// 正常路径 IRQ1 已取走字节,OBF=0,本函数零开销。IRQ1 侧配合:入口先查
/// OBF,空则直接 EOI 返回,避免与本函数抢字节。
/// 遥测只进飞行环(code43),严禁串口打印——控制台打印会混入 shell 回显。
pub fn tick_drain() {
    const STAT_PORT: u16 = 0x64;
    const DATA_PORT: u16 = 0x60;
    unsafe {
        let status = crate::io::inb(STAT_PORT);
        if status & 1 == 0 {
            return; // OBF=0:无待读字节
        }
        loop {
            let st = crate::io::inb(STAT_PORT);
            if st & 1 == 0 {
                break;
            }
            let sc = crate::io::inb(DATA_PORT);
            crate::flight::trace(43, sc as u64);
            if st & 0x20 != 0 {
                // OBF 字节来自鼠标(aux=1):键盘链路不消费(P5 由 usbmouse 接管)。
                continue;
            }
            feed(sc);
        }
    }
}
