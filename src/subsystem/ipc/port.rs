// ipc/port.rs：Port IPC，支持消息模式和流模式（P2/P3）。
//
// Port 支持两种模式：
//   Message 模式：传递带能力句柄的离散消息。
//   Stream 模式：使用环形缓冲区提供类似 pipe/AF_UNIX SOCK_STREAM 的字节流。
//
// 通过 port_setopt(PORT_OPT_STREAM) 切换模式；切换前队列必须为空。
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
use crate::ipc_port;
use crate::process::{CapEntry, CapObject};
use alloc::vec::Vec;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicU32, Ordering};

pub const PORT_MSG_MAX: usize = 4096;
pub const PORT_CAP_MAX: usize = 8;
pub const PORT_STREAM_BUF: usize = 65536; // 64 KiB ring buffer
pub const PORT_BACKLOG_MAX: usize = 16;

pub const PORT_OPT_STREAM: u32 = 1;
pub const PORT_OPT_MSG: u32    = 2;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PortMode {
    Message,
    Stream,
}

//                ڹ      Ϣ ڶ    д   ڼ Ҫ  ֤  Я           󲻱  ͷ ??
//
// 语义采用"发送即复制"：入队时对每个 cap addref（对象多一个引用）。
// PortMessage     ??    / ˿ڹر ʱͨ   Drop  Գ  release??
// 这样发送方持有的 cap 始终有效，接收方拿到一个额外引用。
//
fn cap_retain(c: &CapObject) {
    match c {
        CapObject::PortSend(id) => port_send_addref(*id),
        CapObject::PortRecv(id) => port_recv_addref(*id),
        CapObject::Signal(id) => crate::ipc::signal::signal_addref(*id),
        CapObject::ShmRegion(id) => crate::ipc::shm::shm_addref(*id),
        CapObject::Namespace(id) => crate::ipc::namespace::ns_addref(*id),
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
        _ => {}
    }
}

pub struct PortMessage {
    /// DATA / CONNECT_REQ / FIN / CONTROL
    pub msg_type: u32,
    pub data: Vec<u8>,
    pub caps: Vec<CapEntry>,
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

pub struct Port {
    pub id: u32,
    pub mode: PortMode,
    /// ʵʱ ࣺ   ƶ     ʱ Ĳ ??
    pub rt_class: RtClass,
    pub queue: VecDeque<PortMessage>,
    pub stream_buf: Vec<u8>,
    pub stream_head: usize,
    pub stream_tail: usize,
    pub stream_count: usize,
    pub listening: bool,
    pub backlog: VecDeque<PendingConn>,
    pub send_refs: AtomicU32,
    pub recv_refs: AtomicU32,
    pub used: bool,
    /// 自动模式：创建时默认 true，port_setopt 显式切换后关闭。
    /// 自动模式下 port_enqueue 根据使用模式自动在 Message/Stream 间切换。
    pub auto_mode: bool,
    /// 连续无 caps send 计数（自动模式切换依据）。
    pub stream_hint: u32,
}

impl Port {
    fn empty() -> Self {
        Port {
            id: 0,
            mode: PortMode::Message,
            rt_class: RtClass::Control,
            queue: VecDeque::new(),
            stream_buf: Vec::new(),
            stream_head: 0,
            stream_tail: 0,
            stream_count: 0,
            listening: false,
            backlog: VecDeque::new(),
            send_refs: AtomicU32::new(0),
            recv_refs: AtomicU32::new(0),
            used: false,
            auto_mode: true,
            stream_hint: 0,
        }
    }

    fn stream_readable(&self) -> bool { self.stream_count > 0 }

    fn stream_read(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.stream_count);
        let cap = self.stream_buf.len();
        if cap == 0 { return 0; }
        for i in 0..n {
            out[i] = self.stream_buf[self.stream_head];
            self.stream_head = (self.stream_head + 1) % cap;
        }
        self.stream_count -= n;
        n
    }

    fn stream_write(&mut self, src: &[u8]) -> usize {
        let cap = self.stream_buf.len();
        if cap == 0 { return 0; }
        let space = cap - self.stream_count;
        let n = src.len().min(space);
        for i in 0..n {
            self.stream_buf[self.stream_tail] = src[i];
            self.stream_tail = (self.stream_tail + 1) % cap;
        }
        self.stream_count += n;
        n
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

pub fn port_create() -> Option<u32> {
    port_create_with_class(RtClass::Control)
}

/// Create a Port with a specific real-time class.
pub fn port_create_with_class(rt_class: RtClass) -> Option<u32> {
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
        p.queue.clear();
        p.stream_count = 0;
        p.stream_head = 0;
        p.stream_tail = 0;
        p.listening = false;
        p.backlog.clear();
        p.auto_mode = true;
        p.stream_hint = 0;
        if p.mode == PortMode::Stream && p.stream_buf.len() < PORT_STREAM_BUF {
            p.stream_buf = alloc::vec![0u8; PORT_STREAM_BUF];
        }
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
    if p.mode == PortMode::Stream {
        p.stream_buf = alloc::vec![0u8; PORT_STREAM_BUF];
    }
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
                released = core::mem::take(&mut p.queue);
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
                released = core::mem::take(&mut p.queue);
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
    // Validate before retaining capabilities. This also ensures an early
    // error cannot run PortMessage::drop while holding a port-table lock.
    if msg.data.len() > PORT_MSG_MAX || msg.caps.len() > PORT_CAP_MAX {
        return Err(EMSGSIZE);
    }
    // 关 addref 所有携带能力：无论最终入队成功还是提前返回，
    // msg ??Drop     Գ  release    ֤    ƽ  ??
    for c in &msg.caps {
        cap_retain(&c.object);
    }

    let mut evicted = None;
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;

    let has_caps = !msg.caps.is_empty();

    // 自动模式切换检测。
    if p.auto_mode {
        // Stream→Message: send 带 caps + stream 无积压 → 回到消息模式。
        if has_caps && p.mode == PortMode::Stream && p.stream_count == 0 {
            p.mode = PortMode::Message;
            p.stream_hint = 0;
        }
    }

    // Stream 模式（无论自动还是手动）：数据直接写入环形缓冲（RT/audio
    // 语义）。存量修复:此前恒返 EINVAL,sys_port_send 对 Audio 类端口
    // 恒失败。满 → EAGAIN,无读者 → EPIPE(与 port_stream_write 同语义,
    // 但此处已持表锁,不能外调再锁)。部分写入按已写字节成功返回。
    if p.mode == PortMode::Stream {
        if p.recv_refs.load(Ordering::Relaxed) == 0 {
            return Err(EPIPE);
        }
        let n = p.stream_write(&msg.data);
        if n == 0 {
            return Err(EAGAIN);
        }
        let pid = p.id;
        drop(g);
        wake_port_waiters(pid);
        return Ok(());
    }

    if p.recv_refs.load(Ordering::Relaxed) == 0 {
        return Err(EPIPE);
    }

    // 自动模式：累积无 caps send 计数。连续 ≥8 次 + queue 空 + data ≤上限
    // → 自动切 Stream 模式，本条数据直接写入 stream 缓冲区。
    if p.auto_mode {
        if !has_caps && p.queue.is_empty() && msg.data.len() <= PORT_MSG_MAX {
            p.stream_hint = p.stream_hint.saturating_add(1);
            if p.stream_hint >= 8 {
                // 切换到 Stream 模式。
                if p.stream_buf.len() < PORT_STREAM_BUF {
                    p.stream_buf = alloc::vec![0u8; PORT_STREAM_BUF];
                    p.stream_head = 0;
                    p.stream_tail = 0;
                    p.stream_count = 0;
                }
                p.mode = PortMode::Stream;
                p.stream_hint = 0;
                // 本条数据写入 stream 缓冲区。
                let n = p.stream_write(&msg.data);
                drop(g);
                if n > 0 {
                    wake_port_waiters(id);
                }
                return Ok(());
            }
        } else if has_caps {
            // 带 caps 的 send 重置计数
            p.stream_hint = 0;
        }
    }

    // Apply real-time class queue-full policy.
    // Cap the queue at PORT_MSG_MAX messages (arbitrary limit).
    let queue_depth = match p.rt_class {
        // Control/audio queues are deliberately bounded tightly so callers
        // observe back-pressure instead of unbounded kernel memory growth.
        RtClass::Audio => 64,
        RtClass::Event => PORT_MSG_MAX,
        RtClass::Control => PORT_MSG_MAX,
    };
    if p.queue.len() >= queue_depth {
        match p.rt_class {
            RtClass::Control => {
                // Caller must block 鈥?signal EAGAIN; the syscall layer handles blocking.
                return Err(EAGAIN);
            }
            RtClass::Event => {
                // Drop the oldest message to make room for the newest.
                // Defer its Drop until after the table lock is released.
                evicted = p.queue.pop_front();
            }
            RtClass::Audio => {
                // Never block the real-time thread 鈥?drop this message immediately.
                return Err(EAGAIN);
            }
        }
    }
    p.queue.push_back(msg);
    drop(g);
    drop(evicted);
    wake_port_waiters(id);
    Ok(())
}

pub fn port_dequeue(id: u32) -> Option<PortMessage> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id)?;
    p.queue.pop_front()
}

/// 把消息放回队首(port_recv 双检路径在 caps 容量不足/资源不足时原样
/// 退回,不吞消息携带的能力)。
pub fn port_requeue_front(id: u32, msg: PortMessage) {
    let mut g = port_table(id).lock();
    if let Some(p) = g.iter_mut().find(|p| p.used && p.id == id) {
        p.queue.push_front(msg);
    }
}

pub fn port_stream_write(id: u32, data: &[u8]) -> Result<usize, i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    if p.mode != PortMode::Stream {
        return Err(EINVAL);
    }
    if p.recv_refs.load(Ordering::Relaxed) == 0 {
        return Err(EPIPE);
    }
    let n = p.stream_write(data);
    if n == 0 { return Err(EAGAIN); }
    drop(g);
    crate::flight::trace(4, ((id as u64) << 32) | n as u64);
    wake_port_waiters(id);
    Ok(n)
}

pub fn port_stream_read(id: u32, out: &mut [u8]) -> Result<usize, i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    if p.mode != PortMode::Stream {
        return Err(EINVAL);
    }
    if !p.stream_readable() {
        if p.send_refs.load(Ordering::Relaxed) == 0 { return Ok(0); } // EOF
        return Err(EAGAIN);
    }
    let n = p.stream_read(out);
    drop(g);
    if n != 0 { wake_port_waiters(id); }
    Ok(n)
}

pub fn port_stream_available(id: u32) -> usize {
    port_table(id).lock().iter().find(|p| p.used && p.id == id)
        .filter(|p| p.mode == PortMode::Stream).map(|p| p.stream_count).unwrap_or(0)
}

pub fn port_stream_space(id: u32) -> usize {
    port_table(id).lock().iter().find(|p| p.used && p.id == id)
        .filter(|p| p.mode == PortMode::Stream)
        .map(|p| p.stream_buf.len().saturating_sub(p.stream_count)).unwrap_or(0)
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
        return match p.mode {
            PortMode::Message => !p.queue.is_empty() || !p.backlog.is_empty(),
            PortMode::Stream  => p.stream_readable(),
        };
    }
    false
}

/// Number of capabilities carried by the next message, used to validate a
/// receive buffer before dequeuing. `None` means the port is absent or empty.
pub fn port_front_cap_count(id: u32) -> Option<usize> {
    let g = port_table(id).lock();
    let p = g.iter().find(|p| p.used && p.id == id)?;
    p.queue.front().map(|msg| msg.caps.len())
}

/// Readiness predicate shared by the generic poll implementation.
pub fn port_writable(id: u32) -> bool {
    let g = port_table(id).lock();
    let Some(p) = g.iter().find(|p| p.used && p.id == id) else { return false; };
    if p.recv_refs.load(Ordering::Relaxed) == 0 { return false; }
    match p.mode {
        PortMode::Message => p.queue.len() < PORT_MSG_MAX,
        PortMode::Stream => p.stream_count < PORT_STREAM_BUF,
    }
}

pub fn port_setopt(id: u32, opt: u32) -> Result<(), i32> {
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    // 显式 setopt 关闭自动模式：用户已明确选择。
    p.auto_mode = false;
    p.stream_hint = 0;
    match opt {
        PORT_OPT_STREAM => {
            if !p.queue.is_empty() { return Err(EBUSY); }
            if p.mode == PortMode::Stream { return Ok(()); }
            if p.stream_buf.len() < PORT_STREAM_BUF {
                p.stream_buf = alloc::vec![0u8; PORT_STREAM_BUF];
            }
            p.stream_head = 0;
            p.stream_tail = 0;
            p.stream_count = 0;
            p.mode = PortMode::Stream;
            Ok(())
        }
        PORT_OPT_MSG => {
            if p.stream_count > 0 { return Err(EBUSY); }
            p.mode = PortMode::Message;
            Ok(())
        }
        _ => Err(EINVAL),
    }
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

fn wake_port_waiters(id: u32) {
    use crate::process::{ProcState, ThreadState};
    let now = crate::time::ticks();
    crate::flight::trace(5, id as u64);
    let me = crate::percpu::cpu_id();
    let mut local_wake = false;
    let mut procs = crate::process::table_locked();
    for p in procs.iter_mut() {
        if matches!(p.state, ProcState::Free | ProcState::Exiting | ProcState::Zombie) {
            continue;
        }
        for t in p.threads.iter_mut() {
            // kind=3 且 wait_id==0 的线程是 poll(-1) 阻塞者：它可能在轮询
            // 本端口（poll 自带复检，假唤醒无害），必须一并唤醒——否则
            // 端口数据到达后 poll 永远睡眠（sudo-rs event loop 挂死根因）。
            let poll_any = t.ipc_wait_kind == 3 && t.ipc_wait_id == 0;
            if t.state == ThreadState::Blocked
                && (t.ipc_wait_kind == 2 || t.ipc_wait_kind == 3)
                && (t.ipc_wait_id == id || poll_any)
            {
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
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                t.ipc_block_tick = 0;
                t.state = ThreadState::Runnable;
                let prio = t.priority.saturating_add(t.prio_boost);
                let target_cpu = t.last_cpu as u32;
                if t.deadline_active {
                    crate::sched::rq_enqueue_dl_on(target_cpu, p.pid, t.tid, prio, t.vruntime, t.deadline_ns);
                } else {
                    crate::sched::rq_enqueue_on(target_cpu, p.pid, t.tid, prio, t.vruntime);
                }
                if target_cpu == me {
                    local_wake = true;
                } else {
                    crate::apic::send_ipi(target_cpu as u8);
                }
            }
        }
    }
    drop(procs);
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
        PortMessage { msg_type: msg_type::DATA, data: data.to_vec(), caps: alloc::vec![] }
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
        let msg = PortMessage { msg_type: msg_type::DATA, data: big, caps: alloc::vec![] };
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
        let msg = PortMessage { msg_type: msg_type::CONTROL, data: alloc::vec![], caps: alloc::vec![cap] };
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
        // Fill the queue to capacity.
        for _ in 0..PORT_MSG_MAX {
            let _ = port_enqueue(id, make_msg(b"x"));
        }
        // Audio class: must EAGAIN immediately (never block).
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
        let msg = PortMessage { msg_type: msg_type::CONNECT_REQ, data: alloc::vec![1,2,3], caps: alloc::vec![] };
        port_enqueue(id, msg).unwrap();
        let got = port_dequeue(id).unwrap();
        assert_eq!(got.msg_type, msg_type::CONNECT_REQ);
        assert_eq!(got.data, &[1,2,3]);
    }
}
