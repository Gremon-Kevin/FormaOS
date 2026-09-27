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
                unsafe { crate::pmm::free_frames(frame, 1) };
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

