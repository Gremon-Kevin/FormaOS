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
    crate::ipc_namespace::shm_register(b"uartchan", shm);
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
    let Some(ring) = (unsafe { ioq::byte_ring::ByteRing::attach(ptr as *mut u8) }) else {
        return;
    };
    if !ring.push(b) {
        // 满，丢弃。这是输入链路唯一的丢字节点，必须留痕（少见，采样 8 条）。
        static ND: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if ND.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::diag::emit(crate::diag::Domain::Input, 1, b as u64, 0, 0);
        }
    }
}



pub fn pop() -> Option<u8> {
    let frame = unsafe { UART_FRAME };
    if frame == 0 {
        return None;
    }
    let ring = unsafe { ioq::byte_ring::ByteRing::attach(frame as *mut u8) }?;
    let b = ring.pop()?;
    UART_POPPED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some(b)
}

pub fn pending() -> usize {
    let frame = unsafe { UART_FRAME };
    if frame == 0 {
        return 0;
    }
    unsafe { ioq::byte_ring::ByteRing::attach(frame as *mut u8) }
        .map(|ring| ring.used())
        .unwrap_or(0)
}

// -----------------------------------------------------------------------
// 输入链路停滞取证（唯一判据：已有的四段计数）
//
// 输入只有一条链路，计数也只有这一组：
//   uartchan::push  → UART_PUSHED      （IRQ4 收到字节）
//   uartchan::pop   → UART_POPPED      （tty 的 read(stdin) 取走）
//   pty_write_master→ PTY_BYTES_IN     （tty 把整行写进 pty）
//   pty_read_slave  → PTY_BYTES_OUT    （shell/login 从 pty 读走）
//
// 现场（shscript 偶发"下一行命令没回显"）：串口心跳还在、tty 的 staged
// 也没有 STALL，但输入停在某一环。这里只在**该动的计数 3 秒没动**时发一条
// 结构化事件，既是定位也是回归判据；正常打字（canonical 模式下行未提交时
// PTY_BYTES_IN 不动）不会误报。
// -----------------------------------------------------------------------
static WATCH_LAST_TICK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static WATCH_POPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static WATCH_PTY_OUT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static WATCH_PTY_TICK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// 串口环停滞时，把输入链路两端（tty 服务与 shell/login）的线程现场打出来。
/// 只打第一线程（这些服务都是单线程）；最多每 3s 一次，由调用方限频。
fn dump_input_peers(now: u64) {
    let _ = crate::process::try_with_table(|procs| {
        for p in procs.iter() {
            if !p.is_alive() {
                continue;
            }
            let n = (p.name_len as usize).min(p.name.len());
            let name = &p.name[..n];
            if name != b"tty" && name != b"sh" && name != b"login" && name != b"fpm" {
                continue;
            }
            for t in p.threads.iter().take(1) {
                let packed = ((p.pid as u64) << 32) | t.tid as u64;
                // a=pid|tid  b=state|owner<<8|kind<<16  c=wait_id
                crate::diag::emit(
                    crate::diag::Domain::Input,
                    0x12,
                    packed,
                    (t.state as u8 as u64)
                        | ((t.owner_cpu as u64) << 8)
                        | ((t.ipc_wait_kind as u64) << 16),
                    t.ipc_wait_id as u64,
                );
                // a=pid|tid  b=block_nr  c=age | (kstack_rsp!=0)<<63
                crate::diag::emit(
                    crate::diag::Domain::Input,
                    0x13,
                    packed,
                    t.block_nr,
                    now.saturating_sub(t.last_sched_tick).min(0x7fff_ffff)
                        | ((t.kstack_rsp != 0) as u64) << 63,
                );
            }
        }
    });
}

/// 每 100 tick（1s）调用一次。输出：
///   Input 0x10：串口环里有字节，但 tty 连续 3s 没 pop（tty 卡在别处）
///   Input 0x11：tty 已把输入写进 pty，但 shell 连续 3s 没读（接收端卡住）
pub fn watchdog(now: u64) {
    use core::sync::atomic::Ordering;
    let popped = UART_POPPED.load(Ordering::Relaxed);
    let pty_in = crate::pty::PTY_BYTES_IN.load(Ordering::Relaxed);
    let pty_out = crate::pty::PTY_BYTES_OUT.load(Ordering::Relaxed);
    let pending = pending();

    // 段 A：内核环里有字节，tty 应尽快 pop。
    if pending > 0 {
        if popped == WATCH_POPPED.load(Ordering::Relaxed) {
            let last = WATCH_LAST_TICK.load(Ordering::Relaxed);
            if last != 0 && now.saturating_sub(last) >= 300 {
                crate::diag::emit(
                    crate::diag::Domain::Input,
                    0x10,
                    pending as u64,
                    popped,
                    now.saturating_sub(last),
                );
                dump_input_peers(now);
                WATCH_LAST_TICK.store(now, Ordering::Relaxed);
            } else if last == 0 {
                WATCH_LAST_TICK.store(now, Ordering::Relaxed);
            }
        } else {
            WATCH_POPPED.store(popped, Ordering::Relaxed);
            WATCH_LAST_TICK.store(now, Ordering::Relaxed);
        }
    } else {
        WATCH_POPPED.store(popped, Ordering::Relaxed);
        WATCH_LAST_TICK.store(now, Ordering::Relaxed);
    }

    // 段 B：pty 里还有没被 shell 读走的输入。
    if pty_in > pty_out {
        if pty_out == WATCH_PTY_OUT.load(Ordering::Relaxed) {
            let last = WATCH_PTY_TICK.load(Ordering::Relaxed);
            if last != 0 && now.saturating_sub(last) >= 300 {
                crate::diag::emit(
                    crate::diag::Domain::Input,
                    0x11,
                    pty_in,
                    pty_out,
                    now.saturating_sub(last),
                );
                WATCH_PTY_TICK.store(now, Ordering::Relaxed);
            } else if last == 0 {
                WATCH_PTY_TICK.store(now, Ordering::Relaxed);
            }
        } else {
            WATCH_PTY_OUT.store(pty_out, Ordering::Relaxed);
            WATCH_PTY_TICK.store(now, Ordering::Relaxed);
        }
    } else {
        WATCH_PTY_OUT.store(pty_out, Ordering::Relaxed);
        WATCH_PTY_TICK.store(now, Ordering::Relaxed);
    }
}

