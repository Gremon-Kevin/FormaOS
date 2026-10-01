// src/modules/driver/kbdchan.rs ??键 ??scancode 共享通道（M4：中断→用户态）
//
// IRQ1 handler 把原 ?scancode push 进一 ?内核保留物理 ?上 ??SPSC
// 环形缓冲；用户态键盘驱动服务（keybdmgr） ??SYS_DSM_KBD_ATTACH(358)
// 把该帧映射进自身地址空间（只??+ 消 ??head），轮询并自行解码 ?//
// 布局（与 libdsm RingHeader 对齐的简化版）：
//   [0..4)   head u32  （consumer 写，用户态推进）
//   [4..8)   tail u32  （producer 写，IRQ 推进 ?//   [8..12)  cap  u32  （容 ?= BUF_SIZE??//   [12..16) pad
//   [16..)   buf[cap]  scancode 环形缓冲。
//
// 锁无关：单生产者（IRQ1?? 单消费者（keybdmgr 单线程），原子读写在
// x86 上 ??u32 对齐访问是原子的；IRQ 上下文不开锁 ??

pub const KBD_BUF_SIZE: usize = 256; // 2 的幂，便于掩码取模。
const HEADER: usize = 16;

static mut KBD_FRAME: u64 = 0;
/// 内核保留帧（boot 早期 ?kbdchan::init 分配，物理地址固定） ?
static mut KBD_SHM: u64 = 0;
/// 共享对 ??id（P1：通 ??DSM 共享内存，keybdmgr 按名??"kbdchan" 查找 ?attach） ??

pub fn init() {
/// boot 早期初始化：分配共享帧、清零、登记到匿名共享表并注册名字??
    let frame = crate::pmm::alloc_frame_below(0x4000_0000);
    let frame = match frame {
        Some(f) => f,
        None => {
            crate::idt::serial_line("[kbdchan] no low frame");
            return;
        }
    };
    unsafe {
        KBD_FRAME = frame;
    }
    crate::pmm::inc_refcount(frame);
    // 共享 ?cache ??lookup 要 ??refcount > 0：内核借一个引用 ?
    let shm = crate::vmm::anon_shm_alloc_id();
    // 存量修复:insert 已存在有效条目时改用现有帧(并发 init 防御)。
    let frame = match crate::vmm::anon_shm_frame_insert(shm, 0, frame) {
        Ok(()) => frame,
        Err(existing) => {
            if crate::pmm::dec_refcount(frame) == 0 {
                crate::pmm::free_frames(frame, 1)
            }
            crate::pmm::inc_refcount(existing);
            existing
        }
    };
    crate::vmm::anon_shm_name_register(shm, b"kbdchan");
    unsafe {
        KBD_SHM = shm;
    }
    let ptr = frame as *mut u8;
    // 低地址恒等映射区：IRQ 上下文可直 ??`phys as *mut u8` 访问 ?    // 不经 ?phys_win（ ??ensure_phys_mapping 会碰页表，IRQ 中禁止）??
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        // cap 固定 ?BUF_SIZE
        *(ptr.add(8) as *mut u32) = KBD_BUF_SIZE as u32;
    }
}



fn header(ptr: *const u8) -> *const u32 {
    ptr as *const u32
}

pub fn push(sc: u8) {
/// IRQ1 handler：push 一??scancode。满则丢弃（head 追赶 tail 前不覆盖） ??
    let frame = unsafe { KBD_FRAME };
    if frame == 0 {
        return;
    }
    let ptr = frame as *const u8;
    // 恒等映射区直接按物理地址访问（低 1GiB 已映射）??
    let head = unsafe { core::ptr::read_volatile(header(ptr)) };
    let tail = unsafe { core::ptr::read_volatile(header(ptr).add(1)) };
    let next = (tail + 1) & (KBD_BUF_SIZE as u32 - 1);
    if next == head {
        return; // 满，丢弃
    }
    unsafe {
        // buf[tail & (cap-1)] = sc
        let buf = (ptr as *mut u8).add(HEADER);
        core::ptr::write_volatile(buf.add((tail & (KBD_BUF_SIZE as u32 - 1)) as usize), sc);
        core::ptr::write_volatile(header(ptr).add(1) as *mut u32, next);
        // ??tail 必须在数据之后可见（Release 语义 ?x86 TSO 保证 ?
    }
}

/// 时钟 tick 里的键盘兜底轮询:IRQ1 边沿在长 IF 关窗(进程退出/装载的
/// cli 区间)可能被吞,8042 输出缓冲挂着字节无人取。此处循环排空全部
/// 待读字节(硬件队列顺序=注入顺序,顺序天然保序),保证键盘不丢键。
/// 正常路径 IRQ1 已取走字节,OBF=0,本函数零开销;一旦命中即为
/// 中断丢失的实证(节流打点)。IRQ1 侧配合:入口先查 OBF,空则直接
/// EOI 返回,避免与本函数抢字节。
pub fn tick_drain() {
    static DRAINED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    const STAT_PORT: u16 = 0x64;
    const DATA_PORT: u16 = 0x60;
    unsafe {
        let status = crate::io::inb(STAT_PORT);
        if status & 1 == 0 {
            return; // OBF=0:无待读字节
        }
        // 遥测只进飞行环(code43),严禁串口打印——控制台打印会混入
        // shell 回显,污染行内容(曾致测试断言被自己的诊断输出破坏)。
        let n = DRAINED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if n == 0 {
            // 首次兜底即转储 8259 状态:IMR(0x21)/IRR/ISR(OCW3 轮询读)。
            // 判定 IRQ1 是被屏蔽(IMR bit1=1)、卡在 ISR(EOI 丢失)还是
            // IRR 有挂起未交付。
            
            let imr = crate::io::inb(0x21);
            crate::io::outb(0x20, 0x0a); // OCW3: read IRR
            let irr = crate::io::inb(0x20);
            crate::io::outb(0x20, 0x0b); // OCW3: read ISR
            let isr = crate::io::inb(0x20);
            crate::idt::serial_line("[KBD] first fallback, PIC state:");
            crate::idt::serial_hex_line("[KBD] IMR=", imr as u64);
            crate::idt::serial_hex_line("[KBD] IRR=", irr as u64);
            crate::idt::serial_hex_line("[KBD] ISR=", isr as u64);
        }
        let _ = n;
        // 排空所有待读字节(硬件输出缓冲逐字节就绪,读到 OBF=0 为止)。
        loop {
            let st = crate::io::inb(STAT_PORT);
            if st & 1 == 0 {
                break;
            }
            let sc = crate::io::inb(DATA_PORT);
            crate::flight::trace(43, sc as u64);
            if st & 0x20 != 0 {
                // OBF 字节来自鼠标(aux=1):键盘链路不消费,丢弃防止
                // 队列被鼠标包塞满。本配置无鼠标中断,只能在此丢弃。
                continue;
            }
            push(sc);
            crate::syscall::wake_stdin_readers();
        }
    }
}

