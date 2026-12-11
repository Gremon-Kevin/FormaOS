// ipc/port.rs：Port IPC——本仓库唯一 IPC 原语。
//
// 设计法则：
//   1. Port 是 IPC 主体：本体是离散消息队列（PortMessage = 数据 + 能力槽），
//      listen/accept、实时类、namespace 都建立在消息之上。
//   2. 流（Stream 纪律）不是第二种机制，而是消息队列上的字节投影：
//      写按字节并入队尾 DATA 消息（尾部合并+分块），读跨消息拼接。
//      pipe/pty/socketpair 是流投影之上的 POSIX 外观——sys_pipe 仅创建
//      一对流纪律端口，内核不存在独立的 pipe 机制。
//   3. 内核不理解消息头；what/correlation/reply_to 等语义由
//      abi::ipc + libsystem 在消息数据内自行约定。
//
// 纪律创建时确定（Audio 类默认 Stream，其余 Message）；port_setopt 可在
// 队列空时切换。
//
// Listen/accept 语义（AF_UNIX server 风格）：
//   port_listen(id)        - 将 Port 置为监听状态。
//   port_push_conn(id, ..) - 客户端连接时压入 backlog。
//   port_accept(id)        - 从 backlog 取出连接并返回新的 Port id。
//
// syscall 扩展（P3）：
//   345: port_setopt(fd, opt, val)
//   346: port_accept(listen_fd, fds_ptr[2])

use crate::{sync::SpinLock, syscall::{EAGAIN, EBADF, EBUSY, EINVAL, EPIPE, EMSGSIZE}};
use crate::process::{CapEntry, CapObject};
use alloc::vec::Vec;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicU32, Ordering};

pub const PORT_MSG_MAX: usize = 4096;
pub const PORT_CAP_MAX: usize = 8;
pub const PORT_STREAM_BUF: usize = 65536; // 64 KiB：流纪律字节容量上限（按 queued_bytes 记账）
pub const PORT_BACKLOG_MAX: usize = 16;

pub const PORT_OPT_STREAM: u32 = 1;
pub const PORT_OPT_MSG: u32    = 2;
/// 输入耦合端口（见 `Port::input_wake`）：键盘字节到达时唤醒本端口的
/// recv 等待者，让合成器/服务可以"阻塞收消息"而不是按毫秒轮询取键。
pub const PORT_OPT_INPUT_WAKE: u32 = 3;
/// 消息头上盖"发送者 pid"（见 abi::WIRE_HDR_SENDER_OFF）。
/// 只有显式打开的本端口才盖——普通端口载荷是任意字节，不能被改写。
pub const PORT_OPT_WIRE_SENDER: u32 = 4;

/// 实时类决定队列满时的策略（用于音频数据面）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RtClass {
    /// 阻塞发送方（控制命令、配置、RPC）。
    Control,
    /// 覆盖最老消息（状态通知、事件流）。
    Event,
    /// 直接返回 EAGAIN，绝不阻塞实时线程（音频数据面）。
    Audio,
}

///   Ϣ   ͱ ־
pub mod msg_type {
    pub const DATA:        u32 = 0;
    pub const CONNECT_REQ: u32 = 1;
    pub const FIN:         u32 = 2;
    pub const CONTROL:     u32 = 3;
}

/// 端口纪律：决定消息边界的读写语义。
/// Message = 离散消息（主体，一条消息一次收发）；
/// Stream  = 字节投影（写并入队尾消息，读跨消息拼接，边界不可见）。
/// 两种纪律共享同一消息队列存储，区别只在边界是否可见。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PortMode {
    Message,
    Stream,
}

//
//
// 语义采用"发送即复制"：入队时对每个 cap addref（对象多一个引用）。
// PortMessage 被弹出/端口关闭时通过 Drop 释放引用。
// 这样发送方持有的 cap 始终有效，接收方拿到一个额外引用。
//
fn cap_retain(c: &CapObject) {
    match c {
        CapObject::PortSend(id) => port_send_addref(*id),
        CapObject::PortRecv(id) => port_recv_addref(*id),
        CapObject::Signal(id) => crate::ipc::signal::signal_addref(*id),
        CapObject::ShmRegion(id) => crate::ipc::shm::shm_addref(*id),
        CapObject::Namespace(id) => crate::ipc::namespace::ns_addref(*id),
        CapObject::Sandbox(id) => crate::security::sandbox::addref(*id),
        _ => {}
    }
}

fn cap_release(c: &CapObject) {
    match c {
        CapObject::PortSend(id) => port_close_send(*id),
        CapObject::PortRecv(id) => port_close_recv(*id),
        CapObject::Signal(id) => crate::ipc::signal::signal_close(*id),
        CapObject::ShmRegion(id) => crate::ipc::shm::shm_close(*id),
        CapObject::Namespace(id) => crate::ipc::namespace::ns_close(*id),
        CapObject::Sandbox(id) => crate::security::sandbox::close(*id),
        _ => {}
    }
}

pub struct PortMessage {
    /// DATA / CONNECT_REQ / FIN / CONTROL
    pub msg_type: u32,
    pub data: Vec<u8>,
    pub caps: Vec<CapEntry>,
    /// 所在优先级带（入队时写定；requeue_front 按它回插原带）。
    /// Phase F 抢占式并发流：0 = 普通带（默认，纯 FIFO 语义不变）。
    pub band: u8,
    /// 发送者 pid（内核在 send 时填入，客户端无法伪造）。接收方出队后
    /// 经 `SYS_PORT_PEER` 读回，用于在共享服务端口上按消息区分客户端。
    pub sender: u32,
}

//   Ϣ       ڽ   ʱ ͷ   Я           ã   ֤     ʱ??cap_retain  Գ ??
impl Drop for PortMessage {
    fn drop(&mut self) {
        for c in &self.caps {
            cap_release(&c.object);
        }
    }
}

pub struct PendingConn {
    pub port_id: u32,
}

/// 优先级带数（与调度器 8 带对齐；Phase F 抢占式并发流）。
pub const PORT_BANDS: usize = 8;
/// 饥饿防护：低带消息超过此时长未被服务则优先救起（1s @100Hz）。
const PORT_AGING_TICKS: u64 = 100;
/// port_create_ex 标志位：抢占式并发流（仅 root 可创建）。
pub const PORT_FLAG_PREEMPT: u32 = 1;

pub struct Port {
    pub id: u32,
    /// 纪律：Message=离散消息（主体）；Stream=字节投影。见文件头设计法则。
    pub mode: PortMode,
    /// 实时类：决定队列满时的策略。
    pub rt_class: RtClass,
    /// 唯一存储：按优先级带分列的消息队列。两种纪律共享
    ///（Stream 恒用带 0，抢占端口禁 Stream——流视图永不参与抢占）。
    pub queues: [VecDeque<PortMessage>; PORT_BANDS],
    /// 队首消息已消费字节数（仅 Stream 读产生部分消费；恒 < 队首消息长度）。
    pub front_consumed: usize,
    /// 队列待读字节总数 = Σ data.len() - front_consumed（O(1) 容量记账）。
    pub queued_bytes: usize,
    /// 抢占式并发流：dequeue 按带从高到低（默认关 = 纯 FIFO，行为不变）。
    pub preempt: bool,
    /// 各带最近一次被服务的时间（饥饿防护用）。
    pub band_served: [u64; PORT_BANDS],
    pub listening: bool,
    pub backlog: VecDeque<PendingConn>,
    pub send_refs: AtomicU32,
    pub recv_refs: AtomicU32,
    pub used: bool,
    /// 最近一次**出队**消息的发送者 pid（`SYS_PORT_PEER` 读它）。
    /// 按消息记账而不是按到达记账：接收方按序 dequeue，读回的就是刚消费
    /// 那条消息的发送者，多客户端流水线下也不会错配。
    pub last_sender: u32,
    /// "输入耦合端口"：键盘字节到达时也唤醒本端口的 recv 等待者。
    ///
    /// 合成器（compd）的长驻循环必须同时等两类事件：客户端的 wire 消息
    /// 与内核键盘字节。旧实现靠 1–8ms 的 `port_recv_timeout` 轮询去"顺手"
    /// 取键盘，于是每个按键都被这条超时兜底（GUI 下所有程序都比 TTY 慢，
    /// 这是根因之一）。打开这个选项后，`kbdout` 投字节时会把正在本端口
    /// 阻塞的线程一起唤醒——和 Wayland 合成器 poll 输入设备 fd 是同一件事，
    /// 且不需要给某个程序开专用通道：任何端口都能 opt-in。
    pub input_wake: bool,
    /// wire 消息头盖发送者 pid（见 `PORT_OPT_WIRE_SENDER`）。共享服务端口
    /// （compd 的 svc:ui）开它，接收方就不必每条消息再发一次 SYS_PORT_PEER。
    pub wire_sender: bool,
}

impl Port {
    fn empty() -> Self {
        Port {
            id: 0,
            mode: PortMode::Message,
            rt_class: RtClass::Control,
            queues: Default::default(),
            front_consumed: 0,
            queued_bytes: 0,
            preempt: false,
            band_served: [0; PORT_BANDS],
            listening: false,
            backlog: VecDeque::new(),
            send_refs: AtomicU32::new(0),
            recv_refs: AtomicU32::new(0),
            used: false,
            last_sender: 0,
            input_wake: false,
            wire_sender: false,
        }
    }

    /// 全带消息总条数（Message 纪律容量记账）。
    fn total_frames(&self) -> usize {
        self.queues.iter().map(|q| q.len()).sum()
    }
}

/// Stream 写的数据面：按字节并入队——优先尾部合并进队尾纯 DATA 消息，
/// 装不下再分块（≤PORT_MSG_MAX）新建 DATA 消息。调用前须保证 space 足够。
/// 流投影恒用带 0（抢占端口禁 Stream，流视图永不参与抢占）。
fn stream_push_bytes(p: &mut Port, mut data: &[u8]) {
    while !data.is_empty() {
        if let Some(last) = p.queues[0].back_mut() {
            if last.msg_type == msg_type::DATA && last.caps.is_empty()
                && last.data.len() < PORT_MSG_MAX
            {
                let n = (PORT_MSG_MAX - last.data.len()).min(data.len());
                last.data.extend_from_slice(&data[..n]);
                p.queued_bytes += n;
                data = &data[n..];
                continue;
            }
        }
        let n = PORT_MSG_MAX.min(data.len());
        p.queued_bytes += n;
        p.queues[0].push_back(PortMessage {
            msg_type: msg_type::DATA,
            data: data[..n].to_vec(),
            caps: alloc::vec![],
            band: 0,
            sender: 0,
        });
        data = &data[n..];
    }
}

// Port data-plane operations are partitioned by opaque id. This keeps
// unrelated audio/control streams off one global table lock.
const PORT_SHARDS: usize = 8;
static PORT_TABLES: [SpinLock<Vec<Port>>; PORT_SHARDS] = [
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
];
// 单调递增 port id：slot 复用但 id 不复用，避免能力 ABA。
static NEXT_PORT_ID: AtomicU32 = AtomicU32::new(1);

fn alloc_port_id() -> u32 {
    let id = NEXT_PORT_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 { NEXT_PORT_ID.fetch_add(1, Ordering::Relaxed) } else { id }
}

#[inline]
fn port_table(id: u32) -> &'static SpinLock<Vec<Port>> {
    &PORT_TABLES[(id as usize) % PORT_SHARDS]
}

/// 取证：当前端口的引用计数（写端/读端/排队字节）。
///
/// 用途：管道读端永远等不到 EOF（`send_refs` 不归零）时，确认到底有几个
/// 写端引用还活着。
pub fn port_refs(id: u32) -> Option<(u32, u32, usize)> {
    let g = port_table(id).lock();
    let p = g.iter().find(|p| p.used && p.id == id)?;
    Some((
        p.send_refs.load(Ordering::Relaxed),
        p.recv_refs.load(Ordering::Relaxed),
        p.queued_bytes,
    ))
}

pub fn port_create() -> Option<u32> {
    port_create_with_class(RtClass::Control)
}

/// Create a Port with a specific real-time class.
pub fn port_create_with_class(rt_class: RtClass) -> Option<u32> {
    port_create_ex(rt_class, 0)
}

/// Phase F：创建端口（flags 位 0 = 抢占式并发流；仅 root 可创建，门控在
/// syscall 层）。抢占端口必须 Message 纪律——流视图永不参与抢占。
pub fn port_create_ex(rt_class: RtClass, flags: u32) -> Option<u32> {
    let preempt = flags & PORT_FLAG_PREEMPT != 0;
    if preempt && rt_class == RtClass::Audio {
        return None; // Audio 默认 Stream 纪律，与抢占互斥
    }
    let id = alloc_port_id();
    // Audio 类端口默认 Stream 模式（数据面字节流）。
    let default_mode = if rt_class == RtClass::Audio {
        PortMode::Stream
    } else {
        PortMode::Message
    };
    let mut g = port_table(id).lock();
    if let Some(p) = g.iter_mut().find(|p| !p.used) {
        p.id = id;
        p.used = true;
        p.mode = default_mode;
        p.rt_class = rt_class;
        for q in p.queues.iter_mut() { q.clear(); }
        p.front_consumed = 0;
        p.queued_bytes = 0;
        p.preempt = preempt;
        p.band_served = [0; PORT_BANDS];
        p.listening = false;
        p.backlog.clear();
        p.send_refs.store(1, Ordering::Relaxed);
        p.recv_refs.store(1, Ordering::Relaxed);
        return Some(id);
    }
    g.try_reserve(1).ok()?;
    let mut p = Port::empty();
    p.id = id;
    p.used = true;
    p.mode = default_mode;
    p.rt_class = rt_class;
    p.preempt = preempt;
    p.send_refs.store(1, Ordering::Relaxed);
    p.recv_refs.store(1, Ordering::Relaxed);
    g.push(p);
    Some(id)
}

pub fn port_close_send(id: u32) {
    // Drop queued messages after releasing the table lock.  A message can
    // carry a capability to this very port, whose Drop path re-enters this
    // table to release that capability.
    let mut eof_now = false;
    let released = {
        let mut g = port_table(id).lock();
        let mut released = VecDeque::new();
        if let Some(p) = g.iter_mut().find(|p| p.used && p.id == id) {
        // 下溢防护(存量修复:fetch_sub 在 0 上回绕会让端口永释放不了)。
        if p.send_refs.load(Ordering::Relaxed) == 0 {
            return;
        }
        if p.send_refs.fetch_sub(1, Ordering::Relaxed) == 1 {
            // 最后一个写端关闭:进入 EOF 态。此刻正阻塞在该端口
            // 读(kind=2)的等待者必须被唤醒去观察 EOF,否则读者
            // 永久睡眠(cat 卡在 wc|cat 尾读、sh 卡 waitpid 的
            // 控制台假死根因——读者先阻塞、写端后关闭即触发)。
            eof_now = true;
            if p.recv_refs.load(Ordering::Relaxed) == 0
            {
                p.used = false;
                for q in p.queues.iter_mut() {
                    released.extend(q.drain(..));
                }
                p.front_consumed = 0;
                p.queued_bytes = 0;
                p.backlog.clear();
            }
        }
    }
        released
    };
    drop(released);
    if eof_now {
        wake_port_waiters(id);
    }
}

pub fn port_close_recv(id: u32) {
    let mut last_recv = false;
    let released = {
        let mut g = port_table(id).lock();
        let mut released = VecDeque::new();
        if let Some(p) = g.iter_mut().find(|p| p.used && p.id == id) {
        // 下溢防护(同 port_close_send)。
        if p.recv_refs.load(Ordering::Relaxed) == 0 {
            return;
        }
        if p.recv_refs.fetch_sub(1, Ordering::Relaxed) == 1 {
            last_recv = true;
            if p.send_refs.load(Ordering::Relaxed) == 0
            {
                p.used = false;
                for q in p.queues.iter_mut() {
                    released.extend(q.drain(..));
                }
                p.front_consumed = 0;
                p.queued_bytes = 0;
                p.backlog.clear();
            }
        }
    }
        released
    };
    drop(released);
    if last_recv {
        // 对称:最后一个读者关闭,写者(poll POLLOUT/EPIPE 判定)也要能推进。
        wake_port_waiters(id);
    }
}

pub fn port_send_addref(id: u32) {
    let g = port_table(id).lock();
    if let Some(p) = g.iter().find(|p| p.used && p.id == id) {
        p.send_refs.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn port_recv_addref(id: u32) {
    let g = port_table(id).lock();
    if let Some(p) = g.iter().find(|p| p.used && p.id == id) {
        p.recv_refs.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn port_enqueue(id: u32, msg: PortMessage) -> Result<(), i32> {
    port_enqueue_inner(id, msg, 0).map(|_| ())
}

/// 兼容包装：旧调用方只看成功/失败（丢弃字节数）。需要部分写计数的
/// 调用方改用 `port_enqueue_band_count`。
pub fn port_enqueue_band(id: u32, msg: PortMessage, band: u32) -> Result<(), i32> {
    port_enqueue_inner(id, msg, band).map(|_| ())
}

/// Message 纪律的每类消息条数上限（与 enqueue/port_writable 共用）。
fn msg_queue_depth(rt_class: RtClass) -> usize {
    match rt_class {
        // Control/audio queues are deliberately bounded tightly so callers
        // observe back-pressure instead of unbounded kernel memory growth.
        RtClass::Audio => 64,
        RtClass::Event => PORT_MSG_MAX,
        RtClass::Control => PORT_MSG_MAX,
    }
}

/// Phase F：按带入队。band=0 = 普通带（默认 FIFO 语义不变）；
/// band>0 仅抢占端口接受（门控在 syscall 层），流纪律拒绝。
///
/// 返回值 = 本次实际接受的字节数：Message 纪律恒等于 `msg.data.len()`
/// （整条入队），Stream 纪律可能因 `PORT_STREAM_BUF` 余量而部分接受。
/// sys_port_send 应改用本函数并把字节数回传用户，而不是只报成功。
pub fn port_enqueue_band_count(id: u32, msg: PortMessage, band: u32) -> Result<usize, i32> {
    port_enqueue_inner(id, msg, band)
}

fn port_enqueue_inner(id: u32, mut msg: PortMessage, band: u32) -> Result<usize, i32> {
    // Validate before retaining capabilities. This also ensures an early
    // error cannot run PortMessage::drop while holding a port-table lock.
    if msg.data.len() > PORT_MSG_MAX || msg.caps.len() > PORT_CAP_MAX {
        // 尚未 cap_retain：禁止 Drop 把发送方自己的引用释放掉。
        msg.caps.clear();
        return Err(EMSGSIZE);
    }
    if band as usize >= PORT_BANDS {
        msg.caps.clear();
        return Err(EINVAL);
    }
    // 关 addref 所有携带能力：无论最终入队成功还是提前返回，
    // msg 在 Drop 时统一 release，引用保证平衡。
    for c in &msg.caps {
        cap_retain(&c.object);
    }
    msg.band = band as u8;

    let mut evicted = None;
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;

    let has_caps = !msg.caps.is_empty();

    // Stream 纪律：数据按字节并入消息队列（尾部合并+分块），不携能力。
    // 满 → EAGAIN，无读者 → EPIPE。部分写入按已写字节成功返回。
    // RT/audio 语义与容量上限（PORT_STREAM_BUF 字节）与旧字节环一致。
    if p.mode == PortMode::Stream {
        if p.recv_refs.load(Ordering::Relaxed) == 0 {
            return Err(EPIPE);
        }
        if has_caps {
            return Err(EINVAL);
        }
        let space = PORT_STREAM_BUF.saturating_sub(p.queued_bytes);
        let total = msg.data.len().min(space);
        if total == 0 {
            return Err(EAGAIN);
        }
        // H-49：老化时钟从消息到达开始计（此前只在 dequeue 写，机器
        // 上线 1 秒后所有低带都被判定"饿死"，实时带永远排在最后）。
        // 仅在该带由空转非空时打点，避免持续到达把队首消息的等待时间
        // 无限刷新。
        let was_empty = p.queues[0].is_empty();
        stream_push_bytes(p, &msg.data[..total]);
        if was_empty {
            p.band_served[0] = crate::time::ticks();
        }
        let pid = p.id;
        drop(g);
        wake_port_waiters(pid);
        return Ok(total);
    }

    if p.recv_refs.load(Ordering::Relaxed) == 0 {
        return Err(EPIPE);
    }

    // Message 纪律：一条消息一帧，边界保留；实时类作用于消息条数。
    // 非抢占端口：band>0 拒绝（保持纯 FIFO 语义）。
    if band != 0 && !p.preempt {
        return Err(EINVAL);
    }

    // Apply real-time class queue-full policy.
    // Cap the queue at PORT_MSG_MAX messages (arbitrary limit).
    let queue_depth = msg_queue_depth(p.rt_class);
    // H-49：记录目标带入队前是否为空（老化时钟只在空→非空时起算）。
    let band_was_empty = p.queues[band as usize].is_empty();
    if p.total_frames() >= queue_depth {
        match p.rt_class {
            RtClass::Control => {
                // Caller must block 鈥?signal EAGAIN; the syscall layer handles blocking.
                // 契约：Control 满返回 EAGAIN，且与 EPIPE（对端关闭）可区分；
                // 阻塞重试由 syscall 层负责（当前尚无重试，调用方需自旋）。
                return Err(EAGAIN);
            }
            RtClass::Event => {
                // Depth 检查是全带总量，逐出也必须落在非空带：目标带为空时
                // 从最老（编号最低）的非空带取，避免 pop_front 空队列返回
                // None 后仍继续入队（深度永久超标）。
                let victim = if !p.queues[band as usize].is_empty() {
                    band as usize
                } else {
                    (0..PORT_BANDS)
                        .find(|&b| !p.queues[b].is_empty())
                        .unwrap_or(0)
                };
                evicted = p.queues[victim].pop_front();
                p.queued_bytes -= evicted.as_ref().map_or(0, |m| m.data.len());
            }
            RtClass::Audio => {
                // Never block the real-time thread 鈥?drop this message immediately.
                return Err(EAGAIN);
            }
        }
    }
    let accepted = msg.data.len();
    p.queued_bytes += msg.data.len();
    p.queues[band as usize].push_back(msg);
    // H-49：老化时钟从入队时刻起算（按带独立，空→非空时打点）。
    if band_was_empty {
        p.band_served[band as usize] = crate::time::ticks();
    }
    drop(g);
    drop(evicted);
    wake_port_waiters(id);
    Ok(accepted)
}

/// 选带：非抢占端口恒带 0（纯 FIFO）；抢占端口从高带向低带找第一个
/// 非空带，但低带消息超过 PORT_AGING_TICKS 未被服务时优先救起一条
/// （饥饿防护，按带独立记账）。
fn pick_band(p: &Port, now: u64) -> Option<usize> {
    if !p.preempt {
        return if p.queues[0].is_empty() { None } else { Some(0) };
    }
    let mut highest = None;
    for b in (0..PORT_BANDS).rev() {
        if !p.queues[b].is_empty() {
            highest = Some(b);
            break;
        }
    }
    let h = highest?;
    // 饥饿防护：比 h 低的带里若有非空且超过老化阈值未服务的，先救。
    for b in 0..h {
        if !p.queues[b].is_empty() && now.saturating_sub(p.band_served[b]) > PORT_AGING_TICKS {
            return Some(b);
        }
    }
    Some(h)
}

pub fn port_dequeue(id: u32) -> Option<PortMessage> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id)?;
    let band = pick_band(p, crate::time::ticks())?;
    let msg = p.queues[band].pop_front()?;
    p.band_served[band] = crate::time::ticks();
    p.queued_bytes -= msg.data.len() - p.front_consumed;
    p.front_consumed = 0;
    p.last_sender = msg.sender;
    Some(msg)
}

/// H-50：**原子** peek+dequeue。旧的 `port_front_cap_count`（peek）与
/// `port_dequeue` 分两次取表锁，中间消息可能被换掉（选带依赖时间），
/// 导致携带的 cap 数在两次调用间变化——多于 peek 时 `zip()` 截断并
/// 静默丢弃 CapEntry（对象永久泄漏），少于 peek 时白占 fd 槽位。
///
/// 本函数在**一次**表锁内完成选带、校验、出队：
///   * `Ok(Some(msg))` —— 出队成功，`msg.caps.len() <= max_caps`；
///   * `Ok(None)`      —— 端口有效但队列为空；
///   * `Err(EBADF)`    —— 端口不存在；
///   * `Err(EINVAL)`   —— 下一条消息携带的 cap 数 > `max_caps`，消息原样
///                       留在队首（未出队、未丢能力）。
///
/// syscall 侧应在先按 max_caps 预留 fd 槽后调用本函数；若返回 EINVAL
/// 直接上报，无需回滚已预留槽位（本函数不消费消息）。
pub fn port_dequeue_with_caps(id: u32, max_caps: usize) -> Result<Option<PortMessage>, i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    let now = crate::time::ticks();
    let band = match pick_band(p, now) {
        Some(b) => b,
        None => return Ok(None),
    };
    let Some(front) = p.queues[band].front() else { return Ok(None); };
    if front.caps.len() > max_caps {
        return Err(EINVAL);
    }
    let msg = match p.queues[band].pop_front() {
        Some(m) => m,
        None => return Ok(None),
    };
    p.band_served[band] = now;
    p.queued_bytes -= msg.data.len() - p.front_consumed;
    p.front_consumed = 0;
    p.last_sender = msg.sender;
    Ok(Some(msg))
}

/// 把消息放回队首(port_recv 双检路径在 caps 容量不足/资源不足时原样
/// 退回,不吞消息携带的能力)。按消息自带的 band 回插原带原位。
pub fn port_requeue_front(id: u32, msg: PortMessage) {
    let mut g = port_table(id).lock();
    if let Some(p) = g.iter_mut().find(|p| p.used && p.id == id) {
        // H-62：dequeue 只扣了未消费字节（data.len() - front_consumed），
        // 回插必须加回同一数量；加整条会在每次部分消费后退时虚增
        // queued_bytes，最终让活管道永远显示"满"。
        let remaining = msg.data.len().saturating_sub(p.front_consumed);
        p.queued_bytes = p.queued_bytes.saturating_add(remaining);
        p.front_consumed = 0;
        p.queues[msg.band as usize].push_front(msg);
    }
}

/// 字节投影写。错误码契约（syscall 层据此区分）：
///   * `Err(EAGAIN)` (-11) —— 缓冲区满，一个字节都没接受（可重试/阻塞）；
///   * `Err(EPIPE)` (-32)  —— 对端已关闭（recv_refs == 0），不是"满"；
///   * `Err(EINVAL)` (-22) —— 端口不是 Stream 纪律；
///   * `Err(EBADF)` (-9)   —— 端口不存在。
/// 返回值 = 接受的字节数（可能小于 data.len()，即部分写）。
pub fn port_stream_write(id: u32, data: &[u8]) -> Result<usize, i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    if p.mode != PortMode::Stream {
        return Err(EINVAL);
    }
    if p.recv_refs.load(Ordering::Relaxed) == 0 {
        return Err(EPIPE);
    }
    // 字节投影写：并入消息队列，容量按字节计（PORT_STREAM_BUF）。
    let space = PORT_STREAM_BUF.saturating_sub(p.queued_bytes);
    let total = data.len().min(space);
    if total == 0 { return Err(EAGAIN); }
    stream_push_bytes(p, &data[..total]);
    drop(g);
    crate::flight::trace(4, ((id as u64) << 32) | total as u64);
    wake_port_waiters(id);
    Ok(total)
}

/// 字节投影读：跨消息拼接，从队首消息的 front_consumed 续读，取尽即弹出。
/// 注意：`out.is_empty()` 时按 POSIX read(fd,buf,0) 返回 `Ok(0)`，与 EOF
/// 的 `Ok(0)` 数值相同——零长度读必须在 syscall 层短路，不能靠返回值判别。
pub fn port_stream_read(id: u32, out: &mut [u8]) -> Result<usize, i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    if p.mode != PortMode::Stream {
        return Err(EINVAL);
    }
    if p.queues[0].is_empty() {
        if p.send_refs.load(Ordering::Relaxed) == 0 { return Ok(0); } // EOF
        return Err(EAGAIN);
    }
    let mut n = 0usize;
    while n < out.len() && !p.queues[0].is_empty() {
        // 先在不可变借用内完成拷贝决策，再做弹出/记账。
        let (copy, pop);
        {
            let front = p.queues[0].front().expect("queue non-empty checked");
            let avail = front.data.len() - p.front_consumed;
            copy = avail.min(out.len() - n);
            crate::flight::trace_bulk(out.as_ptr() as u64, copy, 3);
            out[n..n + copy]
                .copy_from_slice(&front.data[p.front_consumed..p.front_consumed + copy]);
            pop = p.front_consumed + copy == front.data.len();
        }
        if pop {
            let front = p.queues[0].pop_front().expect("front existed");
            // 只减未消费的剩余字节（已消费部分在非弹出路径逐字节扣过了，
            // 再减整条会重复扣减 → usize 下溢 → 容量恒 0 → 写端永远 EAGAIN）。
            p.queued_bytes -= front.data.len() - p.front_consumed;
            p.front_consumed = 0;
            p.last_sender = front.sender;
        } else {
            p.queued_bytes -= copy;
            p.front_consumed += copy;
        }
        n += copy;
    }
    drop(g);
    if n != 0 { wake_port_waiters(id); }
    Ok(n)
}

/// FIONREAD 语义：端口待读字节数（两种纪律统一为 queued_bytes）。
pub fn port_stream_available(id: u32) -> usize {
    port_table(id).lock().iter().find(|p| p.used && p.id == id)
        .map(|p| p.queued_bytes).unwrap_or(0)
}

/// 流纪律剩余可写字节（仅 Stream 纪律有意义；Message 纪律返回 0）。
pub fn port_stream_space(id: u32) -> usize {
    port_table(id).lock().iter().find(|p| p.used && p.id == id)
        .filter(|p| p.mode == PortMode::Stream)
        .map(|p| PORT_STREAM_BUF.saturating_sub(p.queued_bytes)).unwrap_or(0)
}

pub fn port_send_refs(id: u32) -> u32 {
    port_table(id).lock().iter().find(|p| p.used && p.id == id)
        .map(|p| p.send_refs.load(Ordering::Relaxed)).unwrap_or(0)
}

pub fn port_recv_refs(id: u32) -> u32 {
    port_table(id).lock().iter().find(|p| p.used && p.id == id)
        .map(|p| p.recv_refs.load(Ordering::Relaxed)).unwrap_or(0)
}

pub fn port_has_message(id: u32) -> bool {
    let g = port_table(id).lock();
    if let Some(p) = g.iter().find(|p| p.used && p.id == id) {
        // 统一判定：按带分列队列，任一带有数据/有连接即可读。
        return p.queues.iter().any(|q| !q.is_empty()) || !p.backlog.is_empty();
    }
    false
}

/// Number of capabilities carried by the next message, used to validate a
/// receive buffer before dequeuing. `None` means the port is absent or empty.
pub fn port_front_cap_count(id: u32) -> Option<usize> {
    let g = port_table(id).lock();
    let p = g.iter().find(|p| p.used && p.id == id)?;
    // 与 port_dequeue 同一选带逻辑：peek 的必须是下一将被取出的消息。
    let band = pick_band(p, crate::time::ticks())?;
    p.queues[band].front().map(|msg| msg.caps.len())
}

/// Readiness predicate shared by the generic poll implementation.
pub fn port_writable(id: u32) -> bool {
    let g = port_table(id).lock();
    let Some(p) = g.iter().find(|p| p.used && p.id == id) else { return false; };
    if p.recv_refs.load(Ordering::Relaxed) == 0 { return false; }
    match p.mode {
        // 与 enqueue 同一张每类深度表：Audio(Message 纪律)上限 64，
        // 不能按 4096 谎报可写。
        PortMode::Message => p.total_frames() < msg_queue_depth(p.rt_class),
        PortMode::Stream => p.queued_bytes < PORT_STREAM_BUF,
    }
}

/// 端口是否存在（供 namespace 发布前校验，避免登记悬空 port_id）。
pub fn port_exists(id: u32) -> bool {
    if id == 0 { return false; }
    port_table(id).lock().iter().any(|p| p.used && p.id == id)
}

pub fn port_setopt(id: u32, opt: u32) -> Result<(), i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    match opt {
        PORT_OPT_STREAM => {
            if p.mode == PortMode::Stream { return Ok(()); }
            // 切换纪律仅在队列空时允许，杜绝同一队列混两种边界语义。
            if p.queues.iter().any(|q| !q.is_empty()) { return Err(EBUSY); }
            p.mode = PortMode::Stream;
            Ok(())
        }
        PORT_OPT_MSG => {
            if p.mode == PortMode::Message { return Ok(()); }
            if p.queues.iter().any(|q| !q.is_empty()) { return Err(EBUSY); }
            p.mode = PortMode::Message;
            Ok(())
        }
        PORT_OPT_INPUT_WAKE => {
            p.input_wake = true;
            Ok(())
        }
        PORT_OPT_WIRE_SENDER => {
            p.wire_sender = true;
            Ok(())
        }
        _ => Err(EINVAL),
    }
}

/// 本端口是否要求在消息头里盖发送者 pid（`port_send` 路径每消息查一次；
/// 只持表锁读一个 bool，比一次 syscall 便宜几个数量级）。
pub fn port_wire_sender(id: u32) -> bool {
    let g = port_table(id).lock();
    g.iter().any(|p| p.used && p.id == id && p.wire_sender)
}

/// 端口是否登记了"输入唤醒"（IRQ 上下文用：只 try_lock，拿不到返回
/// `None`，调用方推迟到下一个 tick 重扫，绝不在中断里等锁）。
pub fn port_input_wake_try(id: u32) -> Option<bool> {
    let g = port_table(id).try_lock()?;
    Some(g.iter().any(|p| p.used && p.id == id && p.input_wake))
}

pub fn port_listen(id: u32) -> Result<(), i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    p.listening = true;
    Ok(())
}

pub fn port_push_conn(listen_id: u32, new_port_id: u32) -> Result<(), i32> {
    let mut g = port_table(listen_id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == listen_id).ok_or(EBADF)?;
    if !p.listening { return Err(EINVAL); }
    if p.backlog.len() >= PORT_BACKLOG_MAX { return Err(EAGAIN); }
    p.backlog.push_back(PendingConn { port_id: new_port_id });
    drop(g);
    wake_port_waiters(listen_id);
    Ok(())
}

pub fn port_accept(listen_id: u32) -> Option<u32> {
    let mut g = port_table(listen_id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == listen_id)?;
    p.backlog.pop_front().map(|c| c.port_id)
}

/// SYS_PORT_PEER:最近一次出队消息的发送者 pid。
/// `None` = 端口不存在、或本端口还没收到过任何消息（last_sender==0）。
pub fn port_peer(id: u32) -> Option<u32> {
    let g = port_table(id).lock();
    let p = g.iter().find(|p| p.used && p.id == id)?;
    if p.last_sender == 0 { None } else { Some(p.last_sender) }
}

fn wake_port_waiters(id: u32) {
    wake_port_waiters_impl(Some(id));
}

/// pty 专用：唤醒**所有** kind=2 阻塞者（不看 wait_id）。
///
/// pty 的端口 id 会随槽位重开（login 重启/卸载重挂）变化，按 id 精确唤醒
/// 在 id 变化后会打空——线程永久 Blocked（现场：shell st=Blocked kind=2
/// wait_id=6，此后 300s 零系统调用、提示符不回）。多醒一次是安全的：读端
/// 醒来都会重查 "pty 是否有字节可读"，没有就继续睡。
pub fn wake_all_port_waiters() {
    wake_port_waiters_impl(None);
}

/// 完成一个 READ 槽：从端口读取并写入目标进程页表。
pub fn try_complete_read_token(token: u64) -> bool {
    let Some((pd_phys, user_ptr, len, obj)) = crate::completion::read_args(token) else {
        return false;
    };
    let n = (len as usize).min(4096);
    let mut buf = [0u8; 4096];
    match port_stream_read(obj, &mut buf[..n]) {
        Ok(0) => {
            if port_send_refs(obj) == 0 {
                crate::completion::complete(token, 0);
                true
            } else {
                false
            }
        }
        Ok(r) => {
            let pd = crate::vmm::UserPageDir { phys: pd_phys, pcid: 0 };
            crate::vmm::write_user(&pd, user_ptr, &buf[..r]);
            crate::completion::complete(token, r as i64);
            true
        }
        Err(e) if e == EAGAIN => false,
        Err(_) => {
            crate::completion::complete(token, crate::syscall::EIO as i64);
            true
        }
    }
}

fn wake_port_waiters_impl(id: Option<u32>) {
    use crate::process::{ProcState, ThreadState};
    let now = crate::time::ticks();
    if let Some(x) = id {
        crate::flight::trace(5, x as u64);
    }
    let me = crate::percpu::cpu_id();
    let mut local_wake = false;
    let mut read_waiters: Vec<u64> = Vec::new();
    // V8 拆表：读门 + 每槽单锁，正常 syscall 的单槽访问不会阻塞本扫描。
    crate::process::for_each_process(|p| {
        if matches!(p.state, ProcState::Free | ProcState::Exiting | ProcState::Zombie) {
            return;
        }
        for t in p.threads.iter_mut() {
            if t.state == ThreadState::Blocked && t.pending_completion != 0
                && crate::completion::kind(t.pending_completion)
                    == crate::completion::KIND_PORT_READ
            {
                let id_match = match id {
                    Some(x) => crate::completion::read_args(t.pending_completion)
                        .map(|(_, _, _, obj)| obj == x)
                        .unwrap_or(false),
                    None => true,
                };
                if id_match {
                    read_waiters.push(t.pending_completion);
                    continue;
                }
            }
            // kind=3 且 wait_id==0 的线程是 poll(-1) 阻塞者：它可能在轮询
            // 本端口（poll 自带复检，假唤醒无害），必须一并唤醒——否则
            // 端口数据到达后 poll 永远睡眠（sudo-rs event loop 挂死根因）。
            // kind=4 是有界超时 poll（sys_poll 的超时分支）：同样可能在等
            // 本端口（tty 用 poll(master,10ms) 排空 shell 输出），提前唤醒
            // 后没就绪会继续睡到原 deadline，语义不变。
            let poll_any = (t.ipc_wait_kind == 3 || t.ipc_wait_kind == 4) && t.ipc_wait_id == 0;
            // kind=7 是内核服务 RPC 等待者（svc_wait_reply）：只按回复端口
            // 精确唤醒；pty 通配重放（id=None）不应打扰它。
            let kind_ok = matches!(t.ipc_wait_kind, 2 | 3 | 4)
                || (t.ipc_wait_kind == 7 && id.is_some());
            let id_match = match id {
                Some(x) => t.ipc_wait_id == x,
                None => true, // pty 通配：槽位重开后 id 不可信
            };
            if t.state == ThreadState::Blocked && kind_ok && (id_match || poll_any) {
                // 跨核完成诊断：service RPC 等待者最后运行在别的核，由本核
                // 的回复入队唤醒。用来区分"丢失唤醒"和"跨核调度延迟"。
                if t.ipc_wait_kind == 7 && t.last_cpu as u32 != me {
                    crate::service_fs::svc_diag::cross_cpu(
                        p.pid,
                        t.tid,
                        t.last_cpu as u32,
                        me,
                    );
                }
                // IPC 优先级提升：短等待给更高 boost。
                // dt < 1 tick (<10ms): boost=16; 1-4 tick (10-50ms): boost=8; >50ms: 0。
                let dt = now.saturating_sub(t.ipc_block_tick);
                let boost = if dt < 1 {
                    16u8
                } else if dt < 5 {
                    8u8
                } else {
                    0u8
                };
                if boost > t.prio_boost {
                    t.prio_boost = boost;
                }
                // 若该线程同时挂有定时睡眠（port_recv_timeout 等 kind=2 且
                // sleep_until 的组合），port 唤醒后其定时器条目成为陈旧项：
                // 稍后到期会把**下一个**睡眠的 sleep_until 清零（到期路径
                // 按 (pid,tid) 匹配不区分代际），使该次睡眠永久丢失超时唤醒
                // → 服务线程永眠。唤醒时顺手撤销定时器，陈旧条目归零。
                if t.sleep_until != 0 {
                    t.sleep_until = 0;
                    crate::timer::cancel_for(p.pid, t.tid);
                }
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                // 保留 ipc_block_tick：`port_recv_timeout` 的截止点以它为起点，
                // 唤醒后重放必须沿用同一个起点（否则限时等待永不超时）。
                // 成功/超时/错误返回时由 syscall 清零。
                t.state = ThreadState::Runnable;
                // 与 wake_one_thread 共用同一份唤醒尾（本核优先 / 亲和回退）。
                if crate::sched::enqueue_woken(t, p.pid, me) {
                    local_wake = true;
                }
            }
        }
    });
    for token in read_waiters {
        if try_complete_read_token(token) {
            if let Some((pid, tid)) = crate::completion::owner(token) {
                crate::sched::wake_thread(pid, tid);
            }
        }
    }
    // 仅本地唤醒才 schedule()；跨核由 IPI 在目标核触发。
    if local_wake {
        crate::sched::schedule();
    }
}

pub fn init() {
    for table in &PORT_TABLES { table.lock().clear(); }
}

// -----------------------------------------------------------------------
// 鍗曞厓鍥炲綊娴嬭瘯
// -----------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{CapEntry, CapObject};

    fn reset() { for table in &PORT_TABLES { table.lock().clear(); } }

    fn make_msg(data: &[u8]) -> PortMessage {
        PortMessage { msg_type: msg_type::DATA, data: data.to_vec(), caps: alloc::vec![],
            band: 0,
            sender: 0,
        }
    }

    #[test]
    fn port_create_returns_unique_ids() {
        reset();
        let a = port_create().unwrap();
        let b = port_create().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn port_enqueue_dequeue_message_mode() {
        reset();
        let id = port_create().unwrap();
        assert!(!port_has_message(id));
        port_enqueue(id, make_msg(b"hello")).unwrap();
        assert!(port_has_message(id));
        let msg = port_dequeue(id).unwrap();
        assert_eq!(msg.data, b"hello");
        assert!(!port_has_message(id));
    }

    #[test]
    fn port_enqueue_rejects_oversize_message() {
        reset();
        let id = port_create().unwrap();
        let big = vec![0u8; PORT_MSG_MAX + 1];
        let msg = PortMessage { msg_type: msg_type::DATA, data: big, caps: alloc::vec![],
            band: 0,
            sender: 0,
        };
        assert_eq!(port_enqueue(id, msg), Err(-90i32)); // EMSGSIZE
    }

    #[test]
    fn port_enqueue_epipe_when_no_recv() {
        reset();
        let id = port_create().unwrap();
        port_close_recv(id);
        let r = port_enqueue(id, make_msg(b"x"));
        assert_eq!(r, Err(-32i32)); // EPIPE
    }

    #[test]
    fn port_stream_mode_roundtrip() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        let written = port_stream_write(id, b"stream_data").unwrap();
        assert_eq!(written, 11);
        assert!(port_has_message(id));
        let mut buf = [0u8; 11];
        let read = port_stream_read(id, &mut buf).unwrap();
        assert_eq!(read, 11);
        assert_eq!(&buf, b"stream_data");
    }

    #[test]
    fn port_stream_mode_partial_read() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        port_stream_write(id, b"abcdef").unwrap();
        let mut buf = [0u8; 3];
        let n = port_stream_read(id, &mut buf).unwrap();
        assert_eq!(n, 3);
        assert_eq!(&buf, b"abc");
        // 3 bytes remain
        let mut buf2 = [0u8; 10];
        let n2 = port_stream_read(id, &mut buf2).unwrap();
        assert_eq!(n2, 3);
        assert_eq!(&buf2[..3], b"def");
    }

    #[test]
    fn port_setopt_einval_on_unknown_opt() {
        reset();
        let id = port_create().unwrap();
        assert_eq!(port_setopt(id, 99), Err(-22i32));
    }

    #[test]
    fn port_setopt_ebusy_when_queue_has_messages() {
        reset();
        let id = port_create().unwrap();
        port_enqueue(id, make_msg(b"x")).unwrap();
        assert_eq!(port_setopt(id, PORT_OPT_STREAM), Err(-16i32)); // EBUSY
    }

    #[test]
    fn port_listen_accept() {
        reset();
        let listen_id = port_create().unwrap();
        port_listen(listen_id).unwrap();
        // Simulate a client pushing a connection.
        let conn_id = port_create().unwrap();
        port_push_conn(listen_id, conn_id).unwrap();
        let accepted = port_accept(listen_id).unwrap();
        assert_eq!(accepted, conn_id);
        assert!(port_accept(listen_id).is_none());
    }

    #[test]
    fn port_send_addref_close_lifecycle() {
        reset();
        let id = port_create().unwrap();
        port_send_addref(id); // send_refs = 2
        port_close_send(id);  // send_refs = 1 鈥?still alive
        // Port should still be usable.
        port_enqueue(id, make_msg(b"alive")).unwrap();
        assert!(port_has_message(id));
    }

    #[test]
    fn port_message_mode_caps_transfer() {
        reset();
        let id = port_create().unwrap();
        let cap = CapEntry { object: CapObject::Signal(1), rights: 0 };
        let msg = PortMessage { msg_type: msg_type::CONTROL, data: alloc::vec![], caps: alloc::vec![cap],
            band: 0,
            sender: 0,
        };
        port_enqueue(id, msg).unwrap();
        let received = port_dequeue(id).unwrap();
        assert_eq!(received.caps.len(), 1);
        assert_eq!(received.caps[0].object, CapObject::Signal(1));
        assert_eq!(received.msg_type, msg_type::CONTROL);
    }

    #[test]
    fn port_rt_class_audio_drops_on_full() {
        reset();
        let id = port_create_with_class(RtClass::Audio).unwrap();
        // Audio 类默认 Stream 纪律：容量按字节计（PORT_STREAM_BUF）。
        // 填满 64 KiB：16 × 4096 字节（PORT_MSG_MAX 恰为单消息上限）。
        let chunk = [0u8; PORT_MSG_MAX];
        for _ in 0..(PORT_STREAM_BUF / PORT_MSG_MAX) {
            let _ = port_enqueue(id, make_msg(&chunk));
        }
        // Audio class: must EAGAIN immediately (never block).
        let result = port_enqueue(id, make_msg(b"overflow"));
        assert_eq!(result, Err(-11i32)); // EAGAIN
    }

    #[test]
    fn port_rt_class_audio_message_depth() {
        reset();
        let id = port_create_with_class(RtClass::Audio).unwrap();
        // 显式切回 Message 纪律后，Audio 容量按消息条数计（64）。
        port_setopt(id, PORT_OPT_MSG).unwrap();
        for _ in 0..64 {
            let _ = port_enqueue(id, make_msg(b"x"));
        }
        let result = port_enqueue(id, make_msg(b"overflow"));
        assert_eq!(result, Err(-11i32)); // EAGAIN
    }

    #[test]
    fn port_rt_class_event_overwrites_oldest() {
        reset();
        let id = port_create_with_class(RtClass::Event).unwrap();
        for _ in 0..PORT_MSG_MAX {
            let _ = port_enqueue(id, make_msg(b"old"));
        }
        // Event class: should succeed by dropping oldest.
        port_enqueue(id, make_msg(b"new")).unwrap();
        // Queue depth should remain PORT_MSG_MAX.
        let mut count = 0usize;
        while port_dequeue(id).is_some() { count += 1; }
        assert_eq!(count, PORT_MSG_MAX);
    }

    #[test]
    fn port_message_type_preserved() {
        reset();
        let id = port_create().unwrap();
        let msg = PortMessage { msg_type: msg_type::CONNECT_REQ, data: alloc::vec![1,2,3], caps: alloc::vec![],
            band: 0,
            sender: 0,
        };
        port_enqueue(id, msg).unwrap();
        let got = port_dequeue(id).unwrap();
        assert_eq!(got.msg_type, msg_type::CONNECT_REQ);
        assert_eq!(got.data, &[1,2,3]);
    }

    // ---- 字节投影（融合后）语义 ----

    #[test]
    fn port_stream_coalesces_across_messages() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        port_stream_write(id, b"ab").unwrap();
        port_stream_write(id, b"cde").unwrap();
        let mut buf = [0u8; 5];
        let n = port_stream_read(id, &mut buf).unwrap();
        assert_eq!(n, 5);
        assert_eq!(&buf, b"abcde");
        assert_eq!(port_stream_available(id), 0);
    }

    #[test]
    fn port_stream_partial_consumption_boundary() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        port_stream_write(id, b"abcdef").unwrap();
        // 逐字节读完 6 字节，再读应 EOF 前的 EAGAIN（写端未关）。
        for (i, expect) in b"abcdef".iter().enumerate() {
            let mut one = [0u8; 1];
            let n = port_stream_read(id, &mut one).unwrap();
            assert_eq!(n, 1, "byte {i}");
            assert_eq!(one[0], *expect);
        }
        assert_eq!(port_stream_available(id), 0);
    }

    #[test]
    fn port_stream_tail_merge_keeps_one_message() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        // 逐字节写 3 次：尾部合并后队列里应只有 1 条消息。
        for b in b"xyz" {
            port_stream_write(id, core::slice::from_ref(b)).unwrap();
        }
        let msg = port_dequeue(id).unwrap();
        assert_eq!(msg.data, b"xyz");
        assert!(port_dequeue(id).is_none());
    }

    #[test]
    fn port_stream_eof_after_send_close_with_queued_data() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        port_send_addref(id); // send_refs = 2
        port_stream_write(id, b"pending").unwrap();
        port_close_send(id);  // send_refs = 1：写端仍算开着
        let mut buf = [0u8; 16];
        assert_eq!(port_stream_read(id, &mut buf).unwrap(), 7);
        assert_eq!(&buf[..7], b"pending");
        port_close_send(id);  // send_refs = 0：EOF 态，但积压数据仍可读尽
        // 上面 7 字节已被读走，此刻队列空 → EOF(0)。
        assert_eq!(port_stream_read(id, &mut buf).unwrap(), 0);
    }

    #[test]
    fn port_stream_rejects_caps() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        let cap = CapEntry { object: CapObject::Signal(1), rights: 0 };
        let msg = PortMessage { msg_type: msg_type::DATA, data: b"p".to_vec(), caps: alloc::vec![cap],
            band: 0,
            sender: 0,
        };
        // 流纪律不传能力：EINVAL，且能力引用必须平衡（Drop 释放）。
        assert_eq!(port_enqueue(id, msg), Err(-22i32));
        assert_eq!(port_stream_available(id), 0);
    }

    #[test]
    fn port_stream_partial_write_when_full() {
        reset();
        let id = port_create().unwrap();
        port_setopt(id, PORT_OPT_STREAM).unwrap();
        let chunk = [0u8; PORT_MSG_MAX];
        let full = PORT_STREAM_BUF / PORT_MSG_MAX;
        for _ in 0..full {
            port_stream_write(id, &chunk).unwrap();
        }
        // 还剩 0 字节空间：整段写 → EAGAIN。
        assert_eq!(port_stream_write(id, &chunk), Err(-11i32));
        // 读掉 2048 字节后：再写 4096 → 部分写 2048。
        let mut sink = [0u8; 2048];
        assert_eq!(port_stream_read(id, &mut sink).unwrap(), 2048);
        let written = port_stream_write(id, &chunk).unwrap();
        assert_eq!(written, 2048);
    }
    // ---- Phase F：抢占式并发流 ----

    #[test]
    fn port_preempt_band_order() {
        reset();
        let id = port_create_ex(RtClass::Control, PORT_FLAG_PREEMPT).unwrap();
        let m = |d: &[u8]| PortMessage { msg_type: msg_type::DATA, data: d.to_vec(), caps: alloc::vec![], band: 0, sender: 0 };
        port_enqueue_band(id, m(b"low"), 0).unwrap();
        port_enqueue_band(id, m(b"high"), 5).unwrap();
        port_enqueue_band(id, m(b"mid"), 3).unwrap();
        // 抢占端口按带从高到低：5 → 3 → 0。
        assert_eq!(port_dequeue(id).unwrap().data, b"high");
        assert_eq!(port_dequeue(id).unwrap().data, b"mid");
        assert_eq!(port_dequeue(id).unwrap().data, b"low");
    }

    #[test]
    fn port_non_preempt_rejects_band() {
        reset();
        let id = port_create().unwrap();
        let m = PortMessage { msg_type: msg_type::DATA, data: b"x".to_vec(), caps: alloc::vec![], band: 0, sender: 0 };
        assert_eq!(port_enqueue_band(id, m, 2), Err(-22i32)); // EINVAL
    }

    #[test]
    fn port_preempt_stream_rejected() {
        reset();
        // Audio 默认 Stream 纪律：抢占 + Audio 互斥。
        assert!(port_create_ex(RtClass::Audio, PORT_FLAG_PREEMPT).is_none());
    }

    #[test]
    fn port_preempt_fifo_when_single_band() {
        reset();
        let id = port_create_ex(RtClass::Control, PORT_FLAG_PREEMPT).unwrap();
        let m = |d: &[u8]| PortMessage { msg_type: msg_type::DATA, data: d.to_vec(), caps: alloc::vec![], band: 0, sender: 0 };
        port_enqueue_band(id, m(b"1"), 0).unwrap();
        port_enqueue_band(id, m(b"2"), 0).unwrap();
        port_enqueue_band(id, m(b"3"), 0).unwrap();
        // 同带保持 FIFO。
        assert_eq!(port_dequeue(id).unwrap().data, b"1");
        assert_eq!(port_dequeue(id).unwrap().data, b"2");
        assert_eq!(port_dequeue(id).unwrap().data, b"3");
    }
}
// 追加测试到 tests 模块由下方脚本完成
