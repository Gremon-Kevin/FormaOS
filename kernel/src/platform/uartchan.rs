// kernel/src/platform/uartchan.rs ??串口输入共享通道（M4：中断→用户态）
//
// IRQ4（COM1 RX）handler 把收到的字 ??push 进一 ?内核保留物理 ?上 ??
// SPSC 环形缓冲；用户态输入汇聚服务（keybdmgr）经通用 devmgr attach 把该 ?// 映射进自身地址空间（只 ?+ 消 ??head），轮询后直接写??kbdout 输出环 ?// ??kbdchan 完全对称，唯一区别是载荷为 ASCII 字节（无需 scancode 解码） ?//
// 布局（与 kbdchan 一致） ?//   [0..4)   head u32  （consumer 写，用户态推进）
//   [4..8)   tail u32  （producer 写，IRQ 推进 ?//   [8..12)  cap  u32  （容 ?= BUF_SIZE??//   [12..16) pad
//   [16..)   buf[cap]  ASCII 环形缓冲。
//
// 锁无关：单生产者（IRQ4?? 单消费者（keybdmgr 单线程），原子读写在
// x86 上 ??u32 对齐访问是原子的；IRQ 上下文不开锁 ??

/// 环容量。整个通道只有**一帧** 4 KiB（`init` 里 `FrameKind::Below`），
/// 头部 16 B + 缓冲必须 ≤ 4096，所以上限就是 2048。
///
/// 256 B 在 115200 波特下只有 ~22 ms 的数据量，而 tty 侧 `sys_read(stdin)`
/// 最长睡 100 ms 再重试（见 sys_fs.rs），一次粘贴/连打字就会溢出丢字节。
/// 2048 B ≈ 178 ms，覆盖两个轮询周期。
pub const UART_BUF_SIZE: usize = 2048; // 2 的幂，便于掩码取模。
const HEADER: usize = 16;

/// 串口输入链路累计计数（唯一口径）：IRQ4 push / sys_read pop 的字节数。
pub static UART_PUSHED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static UART_POPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

static mut UART_FRAME: u64 = 0;
/// 内核保留帧（boot 早期 ?uartchan::init 分配，物理地址固定） ?
static mut UART_SHM: u64 = 0;
/// 共享对 ??id（通 ??devmgr 共享内存，keybdmgr 按名??"uartchan" 查找 ?attach） ??

pub fn init() {
/// boot 早期初始化：分配共享帧、清零、登记到匿名共享表并注册名字??
    let frame = crate::pmm::alloc_kind(crate::pmm::FrameKind::Below(0x4000_0000));
    let frame = match frame {
        Some(f) => f,
        None => {
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[uartchan] no low frame");
            return;
        }
    };
    unsafe {
        UART_FRAME = frame;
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
    crate::vmm::anon_shm_name_register(shm, b"uartchan");
    unsafe {
        UART_SHM = shm;
    }
    let ptr = frame as *mut u8;
    // 低地址恒等映射区：IRQ 上下文可直 ??`phys as *mut u8` 访问 ?    // 不经 ?phys_win（ ??ensure_phys_mapping 会碰页表，IRQ 中禁止）??
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        // cap 固定 ?BUF_SIZE
        *(ptr.add(8) as *mut u32) = UART_BUF_SIZE as u32;
    }
}



fn header(ptr: *const u8) -> *const u32 {
    ptr as *const u32
}

pub fn push(b: u8) {
/// IRQ4 handler：push 一个串口字节。满则丢弃（head 追赶 tail 前不覆盖） ??
    UART_PUSHED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let frame = unsafe { UART_FRAME };
    if frame == 0 {
        return;
    }
    let ptr = frame as *const u8;
    // 恒等映射区直接按物理地址访问（低 1GiB 已映射）??
    let head = unsafe { core::ptr::read_volatile(header(ptr)) };
    let tail = unsafe { core::ptr::read_volatile(header(ptr).add(1)) };
    let next = (tail + 1) & (UART_BUF_SIZE as u32 - 1);
    if next == head {
        // 满，丢弃。这是输入链路唯一的丢字节点，必须留痕（少见，采样 8 条）。
        static ND: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if ND.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::diag::emit(crate::diag::Domain::Input, 1, b as u64, 0, 0);
        }
        return; // 满，丢弃
    }
    unsafe {
        // buf[tail & (cap-1)] = b
        let buf = (ptr as *mut u8).add(HEADER);
        core::ptr::write_volatile(buf.add((tail & (UART_BUF_SIZE as u32 - 1)) as usize), b);
        core::ptr::write_volatile(header(ptr).add(1) as *mut u32, next);
        // ??tail 必须在数据之后可见（Release 语义 ?x86 TSO 保证 ?
    }
}



pub fn pop() -> Option<u8> {
    let frame = unsafe { UART_FRAME };
    if frame == 0 {
        return None;
    }
    let ptr = frame as *const u8;
    let head = unsafe { core::ptr::read_volatile(header(ptr)) };
    let tail = unsafe { core::ptr::read_volatile(header(ptr).add(1)) };
    if head == tail {
        return None;
    }
    let buf = unsafe { (ptr as *const u8).add(HEADER) };
    let b = unsafe { core::ptr::read_volatile(buf.add((head & (UART_BUF_SIZE as u32 - 1)) as usize)) };
    unsafe { core::ptr::write_volatile(header(ptr) as *mut u32, (head + 1) & (UART_BUF_SIZE as u32 - 1)); }
    UART_POPPED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some(b)
}

pub fn pending() -> usize {
    let frame = unsafe { UART_FRAME };
    if frame == 0 {
        return 0;
    }
    let ptr = frame as *const u8;
    let head = unsafe { core::ptr::read_volatile(header(ptr)) };
    let tail = unsafe { core::ptr::read_volatile(header(ptr).add(1)) };
    (tail.wrapping_sub(head)) as usize & (UART_BUF_SIZE - 1)
}
