// kernel/src/vfs/service_fs.rs — /dev 与 /sys 的 port 记录转发（Phase D）
//
// 设计（POSIX 兼容层）：程序访问 /dev、/sys 时由内核把请求以 port 消息
// 转发给对应的用户态服务进程：
//   /dev → devmgr（设备管理器，发布名 "svc:dev"）
//   /sys → sysmgr（系统服务管理器，发布名 "svc:sys"）
// 服务启动时创建请求端口（Message 纪律）并经 namespace 发布；内核 rpc()
// 经 ns_lookup 取裸 port id，port_enqueue 请求记录，caps[0] 携带
// PortSend(内核回复端口) 能力；服务处理后经该能力发回响应记录
// （RecordHeader.correlation 原样回带，内核校验防串）。
//
// 同步语义：请求-响应逐条串行。等待期间睡 1 tick 让出 CPU（定时器唤醒
// 后 ERESTART 重放整个 syscall），重放后经 INFLIGHT 快照识别自己的在途
// 请求——与旧环形通道的 LAST_HEAD 同机制，但响应在回复端口排队而非
// 槽内覆盖，配合"单 syscall 单 rpc 调用点"约束（OP_OPEN 合并、FSDIAG
// 教训）天然无互踩。
//
// ctl（按需驱动启动）为单向通知：devmgr 直接 port_send 到 "svc:ctl"，
// 不经过本模块（无回复）。

use crate::sync::SpinLock;
use crate::vfs::Errno;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub use abi::ipc::{SVC_DEV, SVC_SYS, SVC_CTL, SVC_CHANNELS};
pub use abi::ipc::SvcStat;
pub use abi::ipc::{OP_EXISTS, OP_STAT, OP_READ, OP_READDIR, OP_IS_DIR, OP_OPEN, OP_WRITE};
pub use abi::ipc::RSP_DATA_MAX;

use abi::ipc::{
    RecordHeader, SvcReqBody, SvcRspBody,
    REC_MAGIC, REC_FLAG_REPLY, REC_HDR_SIZE, PATH_LEN,
};

/// 内核转发覆盖的通道（SVC_DEV/SVC_SYS；SVC_CTL 是服务间单向通知）。
const KERN_CHANNELS: usize = 2;
/// 每通道最近一次提交的超时窗（tick；PIT ~100Hz，500 ≈ 5s）。
const SVC_TIMEOUT_TICKS: u64 = 500;

/// 内核回复端口（每通道一个；init() 创建）。
static REPLY_PORTS: [AtomicU32; KERN_CHANNELS] = [AtomicU32::new(0), AtomicU32::new(0)];
static NEXT_CORR: AtomicU64 = AtomicU64::new(1);

/// 在途请求快照：重放后识别"这是我自己提交的请求"。
struct Inflight {
    corr: u64,
    op: u8,
    off: u64,
    path: [u8; PATH_LEN],
    path_len: usize,
    tick: u64,
}
static INFLIGHT: [SpinLock<Option<Inflight>>; KERN_CHANNELS] = [
    SpinLock::new(None), SpinLock::new(None),
];

/// boot 初始化：创建内核回复端口。
pub fn init() {
    // 句柄表第一块在进入用户态之前就分配好：open 走的是 syscall 路径
    // （IF=0），别让它第一次调用时才从内核堆拿一块 100+ KiB 的槽数组。
    crate::vfs::init_table();
    for i in 0..KERN_CHANNELS {
        let id = crate::ipc_port::port_create_with_class(crate::ipc_port::RtClass::Control)
            .expect("service_fs reply port");
        REPLY_PORTS[i].store(id, Ordering::Relaxed);
    }
}

fn reply_port(which: usize) -> u32 {
    REPLY_PORTS[which].load(Ordering::Relaxed)
}

/// 服务请求端口：经 namespace 发布名查裸 port id（服务未启动 → None）。
/// ABI 常量带 NUL 结尾（用户态 C 串约定）；内核 ns 表存的名字不含 NUL，
/// 查找前剥掉。
fn service_port(which: usize) -> Option<u32> {
    let name: &[u8] = match which {
        0 => abi::ipc::SVC_NS_DEV,
        1 => abi::ipc::SVC_NS_SYS,
        _ => return None,
    };
    let bare = if name.last() == Some(&0) { &name[..name.len() - 1] } else { name };
    crate::ipc_namespace::ns_lookup(bare)
}

/// 发起一次转发请求（同步，等待服务响应）。
///
/// 等待语义：提交后睡 1 tick 让出 CPU（定时器唤醒 → ERESTART 重放整个
/// syscall），重放后经 INFLIGHT 快照识别自己的请求并收取响应。**绝不
/// 在等待中轮询空转**；假设每通道同一时刻只有一位提交者（当前系统），
/// 且每个 syscall 只有一个 rpc 调用点（OP_OPEN 合并、FSDIAG 教训）。
pub fn rpc(which: usize, op: u8, path: &[u8], offset: u64, out: &mut [u8]) -> Result<(SvcStat, usize), Errno> {
    if which >= KERN_CHANNELS {
        return Err(Errno::ENOENT);
    }
    if path.len() >= PATH_LEN {
        return Err(Errno::ENAMETOOLONG);
    }
    let reply = reply_port(which);
    loop {
        // 1) 回复端口有消息：收取并校验 correlation。
        if crate::ipc_port::port_has_message(reply) {
            if let Some(msg) = crate::ipc_port::port_dequeue(reply) {
                let inf_corr = {
                    let g = INFLIGHT[which].lock();
                    g.as_ref().map(|i| i.corr)
                };
                match parse_response(&msg.data, out, inf_corr) {
                    Ok(result) => {
                        *INFLIGHT[which].lock() = None;
                        return Ok(result);
                    }
                    // stale（超时被弃请求的迟到响应）：丢弃继续等。
                    Err(Errno::EINVAL) => continue,
                    // stale（超时被弃请求的迟到响应）：丢弃继续等。
                    Err(Errno::EINVAL) => continue,
                    Err(e) => {
                        *INFLIGHT[which].lock() = None;
                        return Err(e);
                    }
                }
            }
            continue;
        }
        // 2) 在途快照：识别自己的请求 / 等待他人请求收敛。
        {
            let mut g = INFLIGHT[which].lock();
            if let Some(inf) = g.as_ref() {
                let same = inf.op == op
                    && inf.off == offset
                    && inf.path_len == path.len()
                    && inf.path[..inf.path_len] == *path;
                if crate::time::ticks().saturating_sub(inf.tick) > SVC_TIMEOUT_TICKS {
                    // 超时：弃请求（其迟到响应由步骤 1 的 correlation 检查丢弃）。
                    *g = None;
                    return Err(Errno::EIO);
                }
                if same {
                    drop(g);
                    unsafe { svc_wait_reply(reply)? };
                    continue;
                }
                // 其他调用点的在途请求：等它收敛（其响应被 corr 检查丢弃）。
                drop(g);
                unsafe { svc_wait_reply(reply)? };
                continue;
            }
            // 3) 全新提交。
            let svc = match service_port(which) {
                Some(p) => p,
                None => return Err(Errno::ENOENT),
            };
            let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
            let resp_max = out.len().min(RSP_DATA_MAX) as u16;
            let msg = build_request(op, path, offset, resp_max, corr, reply);
            if crate::ipc_port::port_enqueue(svc, msg).is_err() {
                // 服务端口已失效（服务退出）→ ENOENT；服务死亡已由 sysmgr 上报。
                return Err(Errno::ENOENT);
            }
            let mut p = [0u8; PATH_LEN];
            p[..path.len()].copy_from_slice(path);
            *g = Some(Inflight { corr, op, off: offset, path: p, path_len: path.len(), tick: crate::time::ticks() });
        }
        // 提交后进入等待（下一轮循环步骤 1/2）。
    }
}

fn build_request(op: u8, path: &[u8], offset: u64, resp_max: u16, corr: u64, reply: u32) -> crate::ipc_port::PortMessage {
    let mut frame = [0u8; abi::ipc::SVC_REQ_FRAME];
    let hdr = RecordHeader {
        magic: REC_MAGIC,
        flags: REC_FLAG_REPLY,
        what: op as u32,
        _pad: 0,
        correlation: corr,
        reply_to: reply as u64,
        reserved: 0,
    };
    let body = SvcReqBody {
        path: {
            let mut p = [0u8; PATH_LEN];
            p[..path.len()].copy_from_slice(path);
            p
        },
        offset,
        resp_max,
        _pad: [0; 6],
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            &hdr as *const RecordHeader as *const u8,
            frame.as_mut_ptr(),
            REC_HDR_SIZE,
        );
        core::ptr::copy_nonoverlapping(
            &body as *const SvcReqBody as *const u8,
            frame.as_mut_ptr().add(REC_HDR_SIZE),
            core::mem::size_of::<SvcReqBody>(),
        );
    }
    crate::ipc_port::PortMessage {
        msg_type: crate::ipc_port::msg_type::DATA,
        data: frame.to_vec(),
        // caps[0] = 回复端口的发送能力：服务用它把响应发回来。
        caps: alloc::vec![crate::process::CapEntry {
            object: crate::process::CapObject::PortSend(reply),
            rights: crate::process::CAP_WRITE,
        }],
        band: 0,
    }
}

/// 解析响应帧。correlation 不匹配（迟到响应）→ Err(EINVAL) 由调用方丢弃。
fn parse_response(data: &[u8], out: &mut [u8], expect_corr: Option<u64>) -> Result<(SvcStat, usize), Errno> {
    if data.len() < REC_HDR_SIZE + core::mem::size_of::<SvcRspBody>() {
        return Err(Errno::EIO);
    }
    let rh = unsafe { &*(data.as_ptr() as *const RecordHeader) };
    if rh.magic != REC_MAGIC {
        return Err(Errno::EIO);
    }
    if let Some(c) = expect_corr {
        if rh.correlation != c {
            return Err(Errno::EINVAL); // stale
        }
    }
    let body = unsafe { &*(data.as_ptr().add(REC_HDR_SIZE) as *const SvcRspBody) };
    if body.err != 0 {
        return Err(into_errno(body.err));
    }
    let st = SvcStat { size: body.size, is_dir: body.is_dir != 0, mode: body.mode, ctime: body.ctime, mtime: body.mtime };
    let n = (body.dlen as usize).min(out.len()).min(RSP_DATA_MAX);
    out[..n].copy_from_slice(&body.data[..n]);
    Ok((st, n))
}

/// 等待回复端口出现消息：睡 1 tick + ERESTART 重放（与旧 svc_wait 同机制）。
unsafe fn svc_wait_reply(reply: u32) -> Result<(), Errno> {
    if crate::ipc_port::port_has_message(reply) {
        clear_svc_wait();
        return Ok(());
    }    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    // tick→ns:定时器堆统一 ns 单位(pop_due(now_ns) 比较)
    let deadline = crate::time::deadline_ns_from_ticks(crate::time::ticks().saturating_add(1));
    let now_t = crate::time::ticks();
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                // **有界重试**（0005 §12.76）：服务端不回时，旧实现每 1 tick
                // 重试一次、永不放弃——`vfs::read` 的调用者（shell/loader）
                // 就永久空转，整条 VFS 前端"卡住"，测试表现是"提示符再也不
                // 回"且 stuck dump 为 `block_nr=3 (read) / kind=0 /
                // sleep_left=0` 反复命中。这里用 `ipc_block_tick` 记首次等待
                // 的 tick，超过上限就放弃并返回 EIO（服务真死了就该报错，
                // 不能让调用方无限等）。
                //
                // 上限从 2 s 放宽到 10 s（0005 §12.90）：sysmgr 在高负载下
                // （daccheck/forktest 连跑、大量 stat/open RPC）确实会连续几秒
                // 全速跑用户代码，2 s 会把"活着但忙"误判成"死了"——现场
                // `forktest B: MemFree 84136 -> 0`，第二次读 `/proc/meminfo`
                // 直接 EIO。10 s 仍能界定真死服务。
                const SVC_WAIT_MAX_TICKS: u64 = 1000;
                if t.svc_wait_since != 0
                    && now_t.saturating_sub(t.svc_wait_since) > SVC_WAIT_MAX_TICKS
                {
                    t.svc_wait_since = 0;
                    t.state = crate::process::ThreadState::Running;
                    return Err(Errno::EIO);
                }
                if t.svc_wait_since == 0 {
                    t.svc_wait_since = now_t;
                }
                t.sleep_until = deadline;
                t.state = crate::process::ThreadState::Blocked;
                // lock order 2->3: 进程表锁(2)内注册定时器(3)，无丢失唤醒窗口。
                crate::timer::add(deadline, pid, tid);
            }
        }
    }
    if crate::ipc_port::port_has_message(reply) {
        // 竞态窗口：定时器已注册、线程已 Blocked，但响应已到。
        // 撤销定时器 + 出队 + 恢复 Running（双份队列项会内核栈损坏）。
        crate::timer::cancel_for(pid, tid);
        crate::sched::rq_remove_all(pid, tid);
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = 0;
                t.svc_wait_since = 0;
                t.state = crate::process::ThreadState::Running;
            }
        }
        return Ok(());
    }
    // tickless:重臂 one-shot 到死线,保证 1-tick 唤醒必然发生
    crate::sched::arm_timer_deadline_ns(deadline);
    let _nr = crate::syscall::block_and_restart_syscall();
    crate::syscall::set_replay_nr(_nr as u32);
    // 仅 idle 唤醒路径到达此处：rip 已回退，调用链展开到 trap_handler
    // 后 iret 到 rip-2 重放，本返回值被丢弃。
    Err(Errno::EIO)
}

/// 清掉 RPC 等待起点（成功拿到回复时调用，避免下次等待被旧时间戳误判超时）。
unsafe fn clear_svc_wait() {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let _ = crate::process::try_with_table(|procs| {
        if let Some(t) = procs
            .iter_mut()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
        {
            t.svc_wait_since = 0;
        }
    });
}

fn into_errno(e: i32) -> Errno {    match e {
        1 => Errno::ENOENT,
        2 => Errno::EACCES,
        3 => Errno::EIO,
        4 => Errno::ENOTDIR,
        5 => Errno::EISDIR,
        6 => Errno::EINVAL,
        7 => Errno::EROFS,
        8 => Errno::ENOSPC,
        _ => Errno::EIO,
    }
}

// ---- 兼容层：SYS_SVC_REGISTER/QUERY 保留号位，端口化后为无操作 ----

/// 服务进程注册通道句柄（SYS_SVC_REGISTER）——端口化后服务经 namespace
/// 发布请求端口，本调用保留号位、不再生效。
pub fn register_channel(_which: usize, _shm: u64) -> bool {
    true
}

/// SYS_SVC_QUERY：端口化后无共享通道句柄可查，恒 0。
pub fn channel_handle(_which: usize) -> u64 {
    0
}

/// 通道就绪判定改为"服务已发布请求端口"。
pub fn channel_ready(which: usize) -> bool {
    service_port(which).is_some()
}
