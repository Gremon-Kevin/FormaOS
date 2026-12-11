//! `svc:greet`：外壳 → 登录管理器的唯一请求入口（0013 §5.6）。
//!
//! 为什么外壳不能自己锁屏：锁位（`SYS_SESSION_LOCK`）与 `svc:session` 票
//! 都只能有一个持有者。谁都能写锁位，就等于谁都能把屏刷黑；谁都能建
//! `role=LOCK` 窗，就等于谁都能盖住别人的会话。所以这两件事全部锁在
//! greetd 里，dockd 只发三个 op：
//!
//! | op | 语义 | 受理条件 |
//! | --- | --- | --- |
//! | `0x01 LOCK` | 立刻锁定（幂等） | 会话在跑，且发送方在该会话的进程组里 |
//! | `0x02 LOGOUT` | 结束当前会话回登录页 | 同上（不允许 A 用户踢掉 B 用户的会话） |
//! | `0x03 QUERY` | 回 `EV_STATE`（锁定/阶段/用户） | 无限制（不泄露口令相关状态） |
//!
//! 受理判据用**进程组**而不是 uid：sessiond 起会话时 `setsid()`，
//! 于是 `pgid == sessiond pid`，会话里所有程序（dockd、workbench、终端）
//! 都在这个组里，而登录页（root 的 greetd）自己不在任何一个会话组里。
//! `proc_info` 只有 root 能读，greetd 是 root，判据在服务端一次算清。
//!
//! 线程模型：这个模块跑在一条独立线程上（端口 `recv` 是阻塞的），只往
//! `QUEUE` 里压请求、往请求方回 ACK；**不碰** UI、不碰锁位、不碰窗口——
//! 那些都在主线程的 `Anchor` 里做。压完队列再 `post_wake()`，主循环下一轮
//! （≤2ms）强制出一帧，用户看到的是"点下就锁"。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use libsystem::api;
use libwire::proto::{
    display, greet, system, WireHdr, HDR_LEN, MAX_CAPS, MSG_MAX,
};
use objectui_forma::FormaPlatform;

use crate::session;

/// 服务端纪元（与 compd 同值即可；客户端只用它判"重连后旧事件"）。
const EPOCH: u32 = 1;
/// 本服务支持的 ABI 号。
const ABI_VERSION: u32 = 2;

/// 外壳请求的种类。**不带参数**：锁谁、注销谁由 greetd 自己的会话表决定，
/// 请求方不能说"我要锁 user1"——那正是越权的入口。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Req {
    Lock,
    Logout,
}

static QUEUE: Mutex<Vec<Req>> = Mutex::new(Vec::new());
/// 已发布成功的标记（串口只打一次，便于验收脚本断言）。
static PUBLISHED: AtomicU32 = AtomicU32::new(0);

/// 取走一条待处理请求（主线程 `Anchor` 每帧调）。
pub fn take() -> Option<Req> {
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    q.pop()
}

fn enqueue(req: Req, from: u32) {
    {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        // 幂等合并：锁定只需要"有一次"，连点三下不该排三次。
        if !q.contains(&req) {
            q.push(req);
        }
    }
    eprintln!("[greetd] greet req {req:?} from pid={from}");
    // 主线程可能正睡在 2ms 的循环尾巴上，也可能在等 1Hz 秒脉冲；
    // 叫它立刻出一帧，锁屏才不会有可感知的延迟。
    FormaPlatform::post_wake();
}

/// 发布 `svc:greet` 并开始收请求。失败只打日志、不退出：
/// 登录页本身还能用（键盘/口令/会话都在主线程），只是外壳的锁定按钮变哑。
///
/// **必须开线程**：`listen()` 里的 `port_recv_timeout` 是阻塞循环，在主线程上
/// 跑就等于把 UI 整个停在这一行——串口停在 `svc:greet published`，登录页一辈子
/// 不出第一帧（P3 首次实机就是这么暴露的）。起完线程等发布结果（≤1s），
/// 让 `published()` 的调用点仍然是"同步语义"。
pub fn serve() {
    std::thread::Builder::new()
        .name("greet-svc".into())
        .spawn(|| {
            if let Err(e) = listen() {
                eprintln!("[greetd] svc:greet unavailable: {e}");
            }
        })
        .map_err(|e| eprintln!("[greetd] greet-svc spawn: {e}"))
        .ok();
    for _ in 0..200 {
        if published() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn listen() -> Result<(), String> {
    let port = unsafe { api::port_create(0) };
    if port < 0 {
        return Err(format!("port_create {port}"));
    }
    // 消息头盖章（`PORT_OPT_WIRE_SENDER=4`）：内核在 port_send 那一刻写
    // `sender`，请求方伪造不了 pid——权限判据全靠它。
    unsafe { api::port_setopt(port, 4) };
    let ns = unsafe { api::ns_create(abi::ipc::SVC_NS_GREET.as_ptr()) };
    if ns < 0 {
        return Err(format!("ns_create {ns}"));
    }
    let rc = unsafe { api::ns_register(ns, port) };
    if rc < 0 {
        return Err(format!("ns_register {rc}"));
    }
    PUBLISHED.store(1, Ordering::Relaxed);
    println!("[greetd] svc:greet published");

    let mut buf = vec![0u8; MSG_MAX];
    let mut capbuf = vec![0u32; MAX_CAPS];
    // 请求方的 event port（回 WELCOME / EV_OK 用）。按 pid 去重，只有外壳会连。
    let mut peers: Vec<(u32, i64)> = Vec::new();

    loop {
        // 500ms 超时只当心跳：没有请求时这条线程几乎不占 CPU。
        let n = unsafe {
            api::port_recv_timeout(
                port,
                buf.as_mut_ptr(),
                buf.len(),
                capbuf.as_mut_ptr(),
                capbuf.len(),
                500,
            )
        };
        if n < 0 {
            continue; // EAGAIN = 超时
        }
        let total = n as usize;
        let Some(hdr) = WireHdr::decode(&buf[..total]) else {
            continue;
        };
        if hdr.is_event() {
            continue; // 客户端不该发事件位
        }
        // 发送者：优先读内核盖的章，头里是 0 时退回一次 SYS_PORT_PEER。
        let mut sender = hdr.sender;
        if sender == 0 {
            unsafe { api::port_peer(port, &mut sender) };
        }
        let payload = &buf[HDR_LEN..HDR_LEN + hdr.len as usize];

        match hdr.op {
            system::HELLO => {
                if hdr.capcnt == 0 {
                    continue;
                }
                let events = capbuf[0] as i64;
                peers.retain(|(p, _)| *p != sender);
                peers.push((sender, events));
                let mut body = Vec::with_capacity(16);
                body.extend_from_slice(&EPOCH.to_le_bytes());
                body.extend_from_slice(&sender.to_le_bytes()); // client_id：本服务不用
                body.extend_from_slice(&0u32.to_le_bytes()); // features
                body.extend_from_slice(&ABI_VERSION.to_le_bytes());
                send(events, display::EV_WELCOME, 0, hdr.seq, &body);
                eprintln!("[greetd] greet client pid={sender}");
            }
            greet::LOCK => {
                if allowed(sender) {
                    enqueue(Req::Lock, sender);
                    reply_ok(&peers, sender, hdr.seq);
                } else {
                    eprintln!("[greetd] greet LOCK denied pid={sender}");
                }
            }
            greet::LOGOUT => {
                if allowed(sender) {
                    enqueue(Req::Logout, sender);
                    reply_ok(&peers, sender, hdr.seq);
                } else {
                    eprintln!("[greetd] greet LOGOUT denied pid={sender}");
                }
            }
            greet::QUERY => {
                if let Some((_, events)) = peers.iter().find(|(p, _)| *p == sender) {
                    send(*events, greet::EV_STATE, 0, hdr.seq, &state_body());
                }
            }
            _ => {
                let _ = payload;
            }
        }
    }
}

fn reply_ok(peers: &[(u32, i64)], sender: u32, seq: u32) {
    if let Some((_, events)) = peers.iter().find(|(p, _)| *p == sender) {
        send(*events, greet::EV_OK, 0, seq, &[]);
    }
}

/// `EV_STATE`：`{locked:u32, phase:u32, user_len:u32}` + user 的 UTF-8。
fn state_body() -> Vec<u8> {
    let (running, user) = {
        let s = session::state();
        (s.running, s.user.clone())
    };
    let locked = FormaPlatform::session_locked();
    let phase: u32 = if !running {
        0 // 登录页
    } else if locked {
        2 // 锁屏
    } else {
        1 // 会话中
    };
    let user = user.unwrap_or_default();
    let mut body = Vec::with_capacity(12 + user.len());
    body.extend_from_slice(&(locked as u32).to_le_bytes());
    body.extend_from_slice(&phase.to_le_bytes());
    body.extend_from_slice(&(user.len() as u32).to_le_bytes());
    body.extend_from_slice(user.as_bytes());
    body
}

/// 请求方是否属于当前会话（见文件头：判据是进程组，不是 uid）。
///
/// 会话不在跑时一律拒绝：登录页上的"锁定/注销"没有意义，受理了反而会
/// 出现"登录页自己注销自己"的空转。
fn allowed(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let sid = {
        let s = session::state();
        if !s.running || s.pid <= 0 {
            return false;
        }
        s.pid as u32
    };
    let mut rec = [0u8; 184];
    if unsafe { api::proc_info(pid, rec.as_mut_ptr()) } < 0 {
        return false;
    }
    let pgid = u32::from_le_bytes(rec[40..44].try_into().unwrap());
    pgid == sid
}

fn send(cap: i64, op: u16, object: u32, seq: u32, payload: &[u8]) {
    if cap <= 0 {
        return;
    }
    let hdr = WireHdr::new(op, object, seq, payload.len() as u32, 0);
    let mut out = Vec::with_capacity(HDR_LEN + payload.len());
    out.extend_from_slice(&hdr.encode());
    out.extend_from_slice(payload);
    // 事件端口满时内核返回 EAGAIN；对端不在返回 EPIPE。两个都只重试几次，
    // 失败就算了——外壳自己会重发（点按钮是人的动作，不是流水线）。
    for _ in 0..8 {
        let rc = unsafe { api::port_send(cap, out.as_ptr(), out.len(), core::ptr::null(), 0) };
        if rc >= 0 {
            return;
        }
    }
    eprintln!("[greetd] greet reply dropped op=0x{op:04x} cap={cap}");
}

/// `svc:greet` 是否已经发布（验收/日志用）。
pub fn published() -> bool {
    PUBLISHED.load(Ordering::Relaxed) != 0
}
