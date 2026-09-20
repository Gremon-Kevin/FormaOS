// ipc/port.rs ??˫    Ϣ +  ֽ ??Port  P2 + P3??
//
// Port 涓ょ妯″紡锛?
//   Message ģʽ  Ĭ ϣ    ṹ    Ϣ   У ֧         ݣ   Ϣ ߽籣  ??
//   Stream ģʽ     ֽ    ring buffer     pipe      Ϣ ߽磨AF_UNIX SOCK_STREAM    ݣ ??
//
// 妯″紡閫氳繃 port_setopt(PORT_OPT_STREAM) 鍒囨崲锛堝垏鎹㈠墠闃熷垪蹇呴』涓虹┖锛夈€?
//
// Listen/accept 璇箟锛圓F_UNIX server 渚э級锛?
//   port_listen(id)        鈥?灏?Port 缃负鐩戝惉鐘舵€?
//   port_push_conn(id, ..) 鈥?瀹㈡埛绔繛鎺ユ椂鎺ㄥ叆 backlog
//   port_accept(id)        鈥?浠?backlog 鍙栧嚭杩炴帴锛岃繑鍥炴柊 Port id
//
// syscall 鎵╁睍锛圥3锛夛細
//   345: port_setopt(fd, opt, val)
//   346: port_accept(listen_fd, fds_ptr[2])

use crate::{pipe, sync::SpinLock, syscall::{EAGAIN, EBADF, EBUSY, EINVAL, EPIPE, EMSGSIZE}};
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

/// 瀹炴椂绫诲喅瀹氶槦鍒楁弧鏃剁殑绛栫暐锛堢敤浜庨煶棰戞暟鎹潰锛?
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RtClass {
    /// 闃诲鍙戦€佹柟锛堟帶鍒跺懡浠ゃ€侀厤缃€丷PC锛?
    Control,
    /// 瑕嗙洊鏈€鑰佹秷鎭紙鐘舵€侀€氱煡銆佷簨浠舵祦锛?
    Event,
    /// 鐩存帴杩斿洖 EAGAIN锛岀粷涓嶉樆濉炲疄鏃剁嚎绋嬶紙闊抽鏁版嵁闈級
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
// 璇箟閲囩敤銆屽彂閫佸嵆澶嶅埗銆嶏細鍏ラ槦鏃跺姣忎釜 cap addref锛堝璞″涓€涓紩鐢級锛?
// PortMessage     ??    / ˿ڹر ʱͨ   Drop  Գ  release??
// 杩欐牱鍙戦€佹柟鎸佹湁鐨?cap 濮嬬粓鏈夋晥锛屾帴鏀舵柟鎷垮埌涓€涓澶栧紩鐢ㄣ€?
//
fn cap_retain(c: &CapObject) {
    match c {
        CapObject::PortSend(id) => port_send_addref(*id),
        CapObject::PortRecv(id) => port_recv_addref(*id),
        CapObject::Signal(id) => crate::ipc::signal::signal_addref(*id),
        CapObject::ShmRegion(id) => crate::ipc::shm::shm_addref(*id),
        CapObject::Namespace(id) => crate::ipc::namespace::ns_addref(*id),
        CapObject::PipeRead(id) => pipe::pipe_add_reader(*id as u32),
        CapObject::PipeWrite(id) => pipe::pipe_add_writer(*id as u32),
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
        CapObject::PipeRead(id) => pipe::pipe_close_read(*id as u32),
        CapObject::PipeWrite(id) => pipe::pipe_close_write(*id as u32),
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
// 鍗曡皟閫掑 port id锛歴lot 澶嶇敤浣?id 涓嶅鐢紝閬垮厤鑳藉姏 ABA銆?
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
    let mut g = port_table(id).lock();
    if let Some(p) = g.iter_mut().find(|p| !p.used) {
        p.id = id;
        p.used = true;
        p.mode = PortMode::Message;
        p.rt_class = rt_class;
        p.queue.clear();
        p.stream_count = 0;
        p.stream_head = 0;
        p.stream_tail = 0;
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
    p.rt_class = rt_class;
    p.send_refs.store(1, Ordering::Relaxed);
    p.recv_refs.store(1, Ordering::Relaxed);
    g.push(p);
    Some(id)
}

pub fn port_close_send(id: u32) {
    // Drop queued messages after releasing the table lock.  A message can
    // carry a capability to this very port, whose Drop path re-enters this
    // table to release that capability.
    let released = {
        let mut g = port_table(id).lock();
        let mut released = VecDeque::new();
        if let Some(p) = g.iter_mut().find(|p| p.used && p.id == id) {
        if p.send_refs.fetch_sub(1, Ordering::Relaxed) == 1
            && p.recv_refs.load(Ordering::Relaxed) == 0
        {
            p.used = false;
                released = core::mem::take(&mut p.queue);
            p.backlog.clear();
        }
    }
        released
    };
    drop(released);
}

pub fn port_close_recv(id: u32) {
    let released = {
        let mut g = port_table(id).lock();
        let mut released = VecDeque::new();
        if let Some(p) = g.iter_mut().find(|p| p.used && p.id == id) {
        if p.recv_refs.fetch_sub(1, Ordering::Relaxed) == 1
            && p.send_refs.load(Ordering::Relaxed) == 0
        {
            p.used = false;
                released = core::mem::take(&mut p.queue);
            p.backlog.clear();
        }
    }
        released
    };
    drop(released);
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
    // 鍏?addref 鎵€鏈夋惡甯﹁兘鍔涳細鏃犺鏈€缁堝叆闃熸垚鍔熻繕鏄彁鍓嶈繑鍥烇紝
    // msg ??Drop     Գ  release    ֤    ƽ  ??
    for c in &msg.caps {
        cap_retain(&c.object);
    }

    let mut evicted = None;
    let mut g = port_table(id).lock();
    let p = g.iter_mut().find(|p| p.used && p.id == id).ok_or(EBADF)?;
    if p.mode != PortMode::Message {
        return Err(EINVAL);
    }
    if p.recv_refs.load(Ordering::Relaxed) == 0 {
        return Err(EPIPE);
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
    let mut procs = crate::process::table_locked();
    for p in procs.iter_mut() {
        if matches!(p.state, ProcState::Free | ProcState::Exiting | ProcState::Zombie) {
            continue;
        }
        for t in p.threads.iter_mut() {
            if t.state == ThreadState::Blocked
                && (t.ipc_wait_kind == 2 || t.ipc_wait_kind == 3)
                && t.ipc_wait_id == id
            {
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                t.state = ThreadState::Runnable;
                // 鍞ら啋蹇呴』鍏ラ槦鐩爣鏍?+ 璺ㄦ牳 IPI锛堜笌 futex wake 鐨?P4.5 淇
                // 涓€鑷达級锛歯ext_runnable() 鏄函 runqueue dequeue锛屽彧缃?
                // Runnable 涓嶅叆闃熷垯姘歌繙涓嶈璋冨害锛涘紓鏍告椂鐩爣鏍?idle hlt
                // 涔熸棤浜烘墦鏂€?
                let prio = t.priority.saturating_add(t.prio_boost);
                let target_cpu = t.last_cpu as u32;
                crate::sched::rq_enqueue_on(target_cpu, p.pid, t.tid, prio, t.vruntime);
                if target_cpu != crate::percpu::cpu_id() {
                    crate::apic::send_ipi(target_cpu as u8);
                }
            }
        }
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
