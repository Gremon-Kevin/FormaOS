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
// 同步语义：请求-响应逐条串行。等待使用回复端口完成槽（KIND_SVC_RPC），
// 回复到达直接唤醒并在原内核栈解析响应，不再重放整个 syscall。
// INFLIGHT 快照仍用于识别自己的在途请求——服务端不回时超时弃请求，
// 迟到响应按 correlation 丢弃。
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
    RecordHeader, SvcReqBody, SvcRspBody, SvcNativeReq, SvcBulkRsp,
    REC_MAGIC, REC_FLAG_REPLY, REC_HDR_SIZE, PATH_LEN, SVC_NATIVE_FRAME,
};


// -----------------------------------------------------------------------
// ServiceFs — /dev 与 /sys 的注册式 VFS 后端（V3）
//
// 本模块同时是 RPC 传输 owner 和这两个后端的唯一实现。启动时经
// register_backends() 向下注册进 vfs_mount 的注册表；VFS 侧只持有
// 函数指针查表，不再引用本模块。依赖方向固定为：服务 → VFS。
// -----------------------------------------------------------------------

use crate::filesystem::{FileSystem, FsError};
use crate::inode::{Inode, InodeKind};
use crate::vfs::Stat as VfsStat;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;


/// 内核转发覆盖的通道（0=SVC_DEV, 1=SVC_SYS, 2=SVC_CTL(unused), 3=SVC_FPM）。
const KERN_CHANNELS: usize = 4;
/// 每通道最近一次提交的超时窗（tick；PIT ~100Hz，500 ≈ 5s）。
const SVC_TIMEOUT_TICKS: u64 = 500;

/// 内核回复端口（每通道一个；init() 创建）。
static REPLY_PORTS: [AtomicU32; KERN_CHANNELS] =
    [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static NEXT_CORR: AtomicU64 = AtomicU64::new(1);

/// 在途请求快照：等待/超时后识别"这是我自己提交的请求"。
struct Inflight {
    corr: u64,
    op: u8,
    off: u64,
    path: [u8; PATH_LEN],
    path_len: usize,
    /// 原生动词（what >= 32）请求：用 what/a0/a1/name 匹配。
    native: bool,
    /// 裸 payload 请求（FPM 写路径）：用 what + hash/len 匹配。
    payload: bool,
    what: u32,
    a0: u64,
    a1: u64,
    payload_hash: u64,
    payload_len: usize,
    tick: u64,
}
static INFLIGHT: [SpinLock<Option<Inflight>>; KERN_CHANNELS] = [
    SpinLock::new(None), SpinLock::new(None), SpinLock::new(None), SpinLock::new(None),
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
    // V3：服务向下注册 /dev、/sys；VFS 只查表。
    register_backends();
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
        3 => abi::ipc::SVC_NS_FPM,
        _ => return None,
    };
    let bare = if name.last() == Some(&0) { &name[..name.len() - 1] } else { name };
    crate::ipc_namespace::ns_lookup(bare)
}

fn service_owner(which: usize) -> Option<u32> {
    let name: &[u8] = match which {
        0 => abi::ipc::SVC_NS_DEV,
        1 => abi::ipc::SVC_NS_SYS,
        3 => abi::ipc::SVC_NS_FPM,
        _ => return None,
    };
    let bare = if name.last() == Some(&0) { &name[..name.len() - 1] } else { name };
    crate::ipc_namespace::ns_lookup_owner(bare)
}

/// 单向通知 fpmd：某 PendingUninstall 实例 refcount 已归零，可立即收尾。
///
/// 不等待、不检查回复；fpmd 未启动/端口满时返回 false，调用方保留
/// 待收尾队列（下一次 FPM syscall 再走同步 RPC）。
pub fn notify_fpm_reap(instance: u32) -> bool {
    if instance == 0 {
        return false;
    }
    let Some(svc) = service_port(3) else {
        return false;
    };
    let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
    let msg = build_native_request(
        abi::ipc::SVC_OP_BUNDLE_REAP,
        &[],
        instance as u64,
        0,
        corr,
        reply_port(3),
    );
    crate::ipc_port::port_enqueue(svc, msg).is_ok()
}

/// 服务元数据小缓存：/dev /sys 的 stat/exists/is_dir/open_check 重复调用
/// 很频繁，短 TTL 缓存可直接消掉一次跨地址空间 RPC；设备热插拔靠 TTL 失效。
#[derive(Clone, Copy)]
struct CachedStat {
    which: u8,
    op: u8,
    path_len: u8,
    path: [u8; PATH_LEN],
    tick: u64,
    size: u64,
    is_dir: bool,
    mode: u16,
    ctime: u64,
    mtime: u64,
}

const SVC_CACHE_MAX: usize = 64;
const SVC_CACHE_TTL_TICKS: u64 = 50; // 500ms @100Hz

static SVC_CACHE: SpinLock<Vec<CachedStat>> = SpinLock::new(Vec::new());

fn cache_lookup(which: usize, op: u8, path: &[u8]) -> Option<SvcStat> {
    let now = crate::time::ticks();
    let mut cache = SVC_CACHE.lock();
    if let Some(i) = cache.iter().position(|e| {
        e.which as usize == which
            && e.op == op
            && e.path_len as usize == path.len()
            && e.path[..path.len()] == *path
            && now.saturating_sub(e.tick) <= SVC_CACHE_TTL_TICKS
    }) {
        let e = cache.remove(i);
        cache.push(e);
        return Some(SvcStat {
            size: e.size,
            is_dir: e.is_dir,
            mode: e.mode,
            ctime: e.ctime,
            mtime: e.mtime,
        });
    }
    // 过期项顺手清理。
    cache.retain(|e| now.saturating_sub(e.tick) <= SVC_CACHE_TTL_TICKS);
    None
}

fn cache_store(which: usize, op: u8, path: &[u8], st: &SvcStat) {
    if path.len() >= PATH_LEN {
        return;
    }
    let mut cache = SVC_CACHE.lock();
    if cache.len() >= SVC_CACHE_MAX {
        cache.remove(0);
    }
    let mut ent = CachedStat {
        which: which as u8,
        op,
        path_len: path.len() as u8,
        path: [0; PATH_LEN],
        tick: crate::time::ticks(),
        size: st.size,
        is_dir: st.is_dir,
        mode: st.mode,
        ctime: st.ctime,
        mtime: st.mtime,
    };
    ent.path[..path.len()].copy_from_slice(path);
    cache.push(ent);
}

/// 发请求前先查元数据缓存；只缓存语义稳定的查询类 OP。
fn cacheable(op: u8) -> bool {
    matches!(op, OP_EXISTS | OP_STAT | OP_IS_DIR | OP_OPEN)
}

/// 发起一次转发请求（同步，等待服务响应）。
///
/// 等待语义：提交后阻塞在回复端口完成槽上，回复到达后在同一内核栈
/// 继续解析响应。**绝不在等待中轮询空转**；假设每通道同一时刻只有
/// 一位提交者（当前系统），且每个 syscall 只有一个 rpc 调用点
/// （OP_OPEN 合并、FSDIAG 教训）。
pub fn rpc(which: usize, op: u8, path: &[u8], offset: u64, out: &mut [u8]) -> Result<(SvcStat, usize), Errno> {
    if which >= KERN_CHANNELS {
        return Err(Errno::ENOENT);
    }
    if path.len() >= PATH_LEN {
        return Err(Errno::ENAMETOOLONG);
    }
    if cacheable(op) {
        if let Some(st) = cache_lookup(which, op, path) {
            return Ok((st, 0));
        }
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
                // 没有在途请求时端口里的消息只可能是**已放弃请求的迟到响应**。
                // 绝不能当成"本次请求的回复"返回：那会把别的操作的 payload
                // 交给调用方（数据错配），也会让 doctor/租约拿到假结果。
                let Some(corr) = inf_corr else { continue };
                match parse_response(&msg.data, out, Some(corr)) {
                    Ok(result) => {
                        let (st, n) = result;
                        if cacheable(op) {
                            cache_store(which, op, path, &st);
                        }
                        // 本轮 RPC 结束：清掉等待起点。否则下一条 RPC 会继承
                        // 旧时间戳，`svc_wait_reply` 在第一次等待时就可能直接
                        // 判超时（EIO）——租约/doctor 这类连续 RPC 会被级联打死。
                        finish_rpc(which);
                        return Ok((st, n));
                    }
                    // stale（超时被弃请求的迟到响应）：丢弃继续等。
                    Err(Errno::EINVAL) => continue,
                    Err(e) => {
                        finish_rpc(which);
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
                let same = !inf.native
                    && !inf.payload
                    && inf.op == op
                    && inf.off == offset
                    && inf.path_len == path.len()
                    && inf.path[..inf.path_len] == *path;
                if crate::time::ticks().saturating_sub(inf.tick) > SVC_TIMEOUT_TICKS {
                    // 超时：弃请求（其迟到响应由步骤 1 的 correlation 检查丢弃）。
                    let corr = inf.corr;
                    let elapsed = crate::time::ticks().saturating_sub(inf.tick);
                    *g = None;
                    drop(g);
                    unsafe { clear_svc_wait(); }
                    crate::diag::emit(
                        crate::diag::Domain::Vfs,
                        0x50,
                        (which as u64) << 32,
                        elapsed,
                        corr,
                    );
                    return Err(Errno::EIO);
                }
                if same {
                    drop(g);
                    if let Err(e) = unsafe { svc_wait_reply(reply, which) } {
                        finish_rpc(which);
                        return Err(e);
                    }
                    continue;
                }
                // 其他调用点的在途请求：等它收敛（其响应被 corr 检查丢弃）。
                drop(g);
                if let Err(e) = unsafe { svc_wait_reply(reply, which) } {
                    finish_rpc(which);
                    return Err(e);
                }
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
            *g = Some(Inflight {
                corr, op, off: offset, path: p, path_len: path.len(),
                native: false, payload: false, what: 0, a0: 0, a1: 0,
                payload_hash: 0, payload_len: 0, tick: crate::time::ticks(),
            });
        }
        // 提交后进入等待（下一轮循环步骤 1/2）。
    }
}

/// 原生请求/分块响应（FPM 专用；与 rpc 共用同一 port + reply + inflight 机制）。
/// 返回 (total, this_chunk_len)，数据写入 out。
pub fn rpc_native(
    which: usize,
    what: u32,
    name: &[u8],
    a0: u64,
    a1: u64,
    out: &mut [u8],
) -> Result<(u32, usize), Errno> {
    if which >= KERN_CHANNELS {
        return Err(Errno::ENOENT);
    }
    if name.len() >= 64 {
        return Err(Errno::ENAMETOOLONG);
    }
    let reply = reply_port(which);
    loop {
        if crate::ipc_port::port_has_message(reply) {
            if let Some(msg) = crate::ipc_port::port_dequeue(reply) {
                let inf_corr = {
                    let g = INFLIGHT[which].lock();
                    g.as_ref().map(|i| i.corr)
                };
                // 没有在途请求时端口里的消息只可能是**已放弃请求的迟到响应**；
                // 绝不能当成"本次请求的回复"返回（会把别的操作的 payload
                // 交给调用方）。直接丢弃。
                let Some(corr) = inf_corr else { continue };
                match parse_bulk_response(&msg.data, out, Some(corr)) {
                    Ok(result) => {
                        finish_rpc(which);
                        return Ok(result);
                    }
                    Err(Errno::EINVAL) => continue,
                    Err(e) => {
                        finish_rpc(which);
                        return Err(e);
                    }
                }
            }
            continue;
        }
        {
            let mut g = INFLIGHT[which].lock();
            if let Some(inf) = g.as_ref() {
                let same = inf.native
                    && !inf.payload
                    && inf.what == what
                    && inf.a0 == a0
                    && inf.a1 == a1
                    && inf.path_len == name.len()
                    && inf.path[..inf.path_len] == *name;
                if crate::time::ticks().saturating_sub(inf.tick) > SVC_TIMEOUT_TICKS {
                    let corr = inf.corr;
                    let elapsed = crate::time::ticks().saturating_sub(inf.tick);
                    *g = None;
                    drop(g);
                    unsafe { clear_svc_wait(); }
                    crate::diag::emit(
                        crate::diag::Domain::Vfs,
                        0x50,
                        ((which as u64) << 32) | what as u64,
                        elapsed,
                        corr,
                    );
                    return Err(Errno::EIO);
                }
                if same {
                    drop(g);
                    if let Err(e) = unsafe { svc_wait_reply(reply, which) } {
                        finish_rpc(which);
                        return Err(e);
                    }
                    continue;
                }
                drop(g);
                if let Err(e) = unsafe { svc_wait_reply(reply, which) } {
                    finish_rpc(which);
                    return Err(e);
                }
                continue;
            }
            let svc = match service_port(which) {
                Some(p) => p,
                None => return Err(Errno::ENOENT),
            };
            let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
            let msg = build_native_request(what, name, a0, a1, corr, reply);
            if crate::ipc_port::port_enqueue(svc, msg).is_err() {
                return Err(Errno::ENOENT);
            }
            let mut p = [0u8; PATH_LEN];
            p[..name.len()].copy_from_slice(name);
            *g = Some(Inflight {
                corr, op: 0, off: 0, path: p, path_len: name.len(),
                native: true, payload: false, what, a0, a1,
                payload_hash: 0, payload_len: 0, tick: crate::time::ticks(),
            });
        }
    }
}

/// 裸 payload 请求/分块响应（FPM 写路径；路径可超过 64 字节）。
/// 与 rpc/rpc_native 共用同一个 port + reply + inflight 机制。
pub fn rpc_payload(
    which: usize,
    what: u32,
    payload: &[u8],
    out: &mut [u8],
) -> Result<(u32, usize), Errno> {
    rpc_payload_timeout(which, what, payload, out, SVC_TIMEOUT_TICKS)
}

/// 与 `rpc_payload` 相同，但允许调用方指定超时（FPM 的 verify/install 会
/// 遍历整棵文件树；5s 的通用上限会把正常操作误判为 EIO）。
pub fn rpc_payload_timeout(
    which: usize,
    what: u32,
    payload: &[u8],
    out: &mut [u8],
    timeout_ticks: u64,
) -> Result<(u32, usize), Errno> {
    if which >= KERN_CHANNELS {
        return Err(Errno::ENOENT);
    }
    if payload.len() + REC_HDR_SIZE > crate::ipc_port::PORT_MSG_MAX {
        return Err(Errno::EINVAL);
    }
    let hash = fnv1a(payload);
    let reply = reply_port(which);
    loop {
        if crate::ipc_port::port_has_message(reply) {
            if let Some(msg) = crate::ipc_port::port_dequeue(reply) {
                let inf_corr = {
                    let g = INFLIGHT[which].lock();
                    g.as_ref().map(|i| i.corr)
                };
                // 没有在途请求时端口里的消息只可能是**已放弃请求的迟到响应**；
                // 绝不能当成"本次请求的回复"返回（会把别的操作的 payload
                // 交给调用方）。直接丢弃。
                let Some(corr) = inf_corr else { continue };
                match parse_bulk_response(&msg.data, out, Some(corr)) {
                    Ok(result) => {
                        finish_rpc(which);
                        return Ok(result);
                    }
                    Err(Errno::EINVAL) => continue,
                    Err(e) => {
                        finish_rpc(which);
                        return Err(e);
                    }
                }
            }
            continue;
        }
        {
            let mut g = INFLIGHT[which].lock();
            if let Some(inf) = g.as_ref() {
                let same = inf.payload
                    && inf.what == what
                    && inf.payload_hash == hash
                    && inf.payload_len == payload.len();
                if crate::time::ticks().saturating_sub(inf.tick) > timeout_ticks {
                    let corr = inf.corr;
                    let elapsed = crate::time::ticks().saturating_sub(inf.tick);
                    *g = None;
                    drop(g);
                    unsafe { clear_svc_wait(); }
                    crate::diag::emit(
                        crate::diag::Domain::Vfs,
                        0x50,
                        ((which as u64) << 32) | what as u64,
                        elapsed,
                        corr,
                    );
                    return Err(Errno::EIO);
                }
                if same {
                    drop(g);
                    if let Err(e) = unsafe { svc_wait_reply_max(reply, timeout_ticks, which) } {
                        finish_rpc(which);
                        return Err(e);
                    }
                    continue;
                }
                drop(g);
                if let Err(e) = unsafe { svc_wait_reply_max(reply, timeout_ticks, which) } {
                    finish_rpc(which);
                    return Err(e);
                }
                continue;
            }
            let svc = match service_port(which) {
                Some(p) => p,
                None => return Err(Errno::ENOENT),
            };
            let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
            let msg = build_payload_request(what, payload, corr, reply);
            if crate::ipc_port::port_enqueue(svc, msg).is_err() {
                return Err(Errno::ENOENT);
            }
            *g = Some(Inflight {
                corr, op: 0, off: 0, path: [0u8; PATH_LEN], path_len: 0,
                native: false, payload: true, what, a0: 0, a1: 0,
                payload_hash: hash, payload_len: payload.len(),
                tick: crate::time::ticks(),
            });
        }
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn build_payload_request(
    what: u32,
    payload: &[u8],
    corr: u64,
    reply: u32,
) -> crate::ipc_port::PortMessage {
    let hdr = RecordHeader {
        magic: REC_MAGIC,
        flags: REC_FLAG_REPLY,
        what,
        _pad: 0,
        correlation: corr,
        reply_to: reply as u64,
        reserved: 0,
    };
    let mut data = alloc::vec::Vec::with_capacity(REC_HDR_SIZE + payload.len());
    unsafe {
        data.extend_from_slice(core::slice::from_raw_parts(
            &hdr as *const RecordHeader as *const u8,
            REC_HDR_SIZE,
        ));
    }
    data.extend_from_slice(payload);
    crate::ipc_port::PortMessage {
        msg_type: crate::ipc_port::msg_type::DATA,
        data,
        caps: alloc::vec![crate::process::CapEntry {
            object: crate::process::CapObject::PortSend(reply),
            rights: crate::process::CAP_WRITE,
        }],
        band: 0,
    }
}

fn build_native_request(
    what: u32,
    name: &[u8],
    a0: u64,
    a1: u64,
    corr: u64,
    reply: u32,
) -> crate::ipc_port::PortMessage {
    let hdr = RecordHeader {
        magic: REC_MAGIC,
        flags: REC_FLAG_REPLY,
        what,
        _pad: 0,
        correlation: corr,
        reply_to: reply as u64,
        reserved: 0,
    };
    let mut nm = [0u8; 64];
    nm[..name.len()].copy_from_slice(name);
    let body = SvcNativeReq { name: nm, arg0: a0, arg1: a1 };
    let mut frame = [0u8; SVC_NATIVE_FRAME];
    unsafe {
        core::ptr::copy_nonoverlapping(
            &hdr as *const RecordHeader as *const u8,
            frame.as_mut_ptr(),
            REC_HDR_SIZE,
        );
        core::ptr::copy_nonoverlapping(
            &body as *const SvcNativeReq as *const u8,
            frame.as_mut_ptr().add(REC_HDR_SIZE),
            core::mem::size_of::<SvcNativeReq>(),
        );
    }
    let used = REC_HDR_SIZE + core::mem::size_of::<SvcNativeReq>();
    crate::ipc_port::PortMessage {
        msg_type: crate::ipc_port::msg_type::DATA,
        data: frame[..used].to_vec(),
        caps: alloc::vec![crate::process::CapEntry {
            object: crate::process::CapObject::PortSend(reply),
            rights: crate::process::CAP_WRITE,
        }],
        band: 0,
    }
}

fn parse_bulk_response(
    data: &[u8],
    out: &mut [u8],
    expect_corr: Option<u64>,
) -> Result<(u32, usize), Errno> {
    const BULK_HDR: usize = REC_HDR_SIZE + core::mem::size_of::<SvcBulkRsp>();
    if data.len() < BULK_HDR {
        crate::diag::emit(crate::diag::Domain::Vfs, 0x53, data.len() as u64, 0, expect_corr.unwrap_or(0));
        return Err(Errno::EIO);
    }
    let rh = unsafe { &*(data.as_ptr() as *const RecordHeader) };
    if rh.magic != REC_MAGIC {
        crate::diag::emit(crate::diag::Domain::Vfs, 0x53, data.len() as u64, rh.magic as u64, expect_corr.unwrap_or(0));
        return Err(Errno::EIO);
    }
    if let Some(c) = expect_corr {
        if rh.correlation != c {
            return Err(Errno::EINVAL);
        }
    }
    let body = unsafe { &*(data.as_ptr().add(REC_HDR_SIZE) as *const SvcBulkRsp) };
    if body.err != 0 {
        // 服务端明确返回错误：把 errno 与 correlation 打进统一事件通道，
        // 避免上层只看到 "Input/output error" 却不知道是谁拒绝的。
        // ENOENT 是正常的"查不到"，不刷屏。
        if body.err != -2 {
            crate::diag::emit(
                crate::diag::Domain::Vfs,
                0x51,
                ((rh.what as u64) << 32) | (rh.correlation & 0xffff_ffff),
                body.err as u64,
                data.len() as u64,
            );
        }
        return Err(into_errno(body.err));
    }
    let n = data.len() - BULK_HDR;
    let take = n.min(out.len());
    out[..take].copy_from_slice(&data[BULK_HDR..BULK_HDR + take]);
    Ok((body.total, take))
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
        crate::diag::emit(crate::diag::Domain::Vfs, 0x53, data.len() as u64, 1, expect_corr.unwrap_or(0));
        return Err(Errno::EIO);
    }
    let rh = unsafe { &*(data.as_ptr() as *const RecordHeader) };
    if rh.magic != REC_MAGIC {
        crate::diag::emit(crate::diag::Domain::Vfs, 0x53, data.len() as u64, rh.magic as u64, expect_corr.unwrap_or(0));
        return Err(Errno::EIO);
    }
    if let Some(c) = expect_corr {
        if rh.correlation != c {
            return Err(Errno::EINVAL); // stale
        }
    }
    let body = unsafe { &*(data.as_ptr().add(REC_HDR_SIZE) as *const SvcRspBody) };
    if body.err != 0 {
        if body.err != -2 {
            crate::diag::emit(
                crate::diag::Domain::Vfs,
                0x51,
                ((rh.what as u64) << 32) | (rh.correlation & 0xffff_ffff),
                body.err as u64,
                data.len() as u64,
            );
        }
        return Err(into_errno(body.err));
    }
    let st = SvcStat { size: body.size, is_dir: body.is_dir != 0, mode: body.mode, ctime: body.ctime, mtime: body.mtime };
    let n = (body.dlen as usize).min(out.len()).min(RSP_DATA_MAX);
    out[..n].copy_from_slice(&body.data[..n]);
    Ok((st, n))
}

/// RPC 收尾（成功或失败都走）：清在途快照 + 本线程的等待起点。
///
/// `svc_wait_since` 是**按线程**记录的"本 RPC 从何时开始等"。如果成功路径
/// 忘了清，下一条 RPC 会继承旧时间戳：它一进 `svc_wait_reply` 就被判
/// "已经等了 > 超时窗"，直接返回 EIO。现场是 `fpm doctor` 在连续
/// verify 第二个 bundle 时立即 Input/output error（第一个 verify 耗时超过
/// 5 s 时必现），租约请求也会被同一条 RPC 拖死。
fn finish_rpc(which: usize) {
    if which < KERN_CHANNELS {
        *INFLIGHT[which].lock() = None;
    }
    unsafe { clear_svc_wait(); }
    crate::sync::lockdep::clear_wait((crate::sched::current_pid(), crate::sched::current_tid()));
}

/// 等待回复端口出现消息：有界等待 + 重放 syscall。
///
/// 为什么仍要重放（2026-11-27 实测结论）：
/// rpc 引擎的"在途请求"是**每通道一个** INFLIGHT 槽，且所有进程共用内核
/// 回复端口；调用方靠 correlation + "重放整条 syscall 重新取快照"来收敛。
/// 把等待换成 park + 原栈继续（不重放）后，SMP 下会看到：
///   * ps 读 /State/proc/process 偶发 EIO（迟到/被丢弃的回复之后，
///     INFLIGHT 已由别的调用点清掉，当前调用直接拿到错误）；
///   * 下一次读拿到上一条请求的零长度回复（correlation 恰好匹配旧槽），
///     read_to_string 得到空串，ps 只剩表头。
/// 这不是等待原语的问题，而是 rpc 层依赖"重启即重来"的语义。要真正去掉
/// 重放，必须先把 INFLIGHT 改成每请求队列 + 显式取消，属于独立一轮改造。
/// 因此这里保留重放，只把诊断（Sched 0x90/0x93/0x94）留给下一轮定位。
unsafe fn svc_wait_reply(reply: u32, which: usize) -> Result<(), Errno> {
    svc_wait_reply_max(reply, 1000, which)
}

unsafe fn svc_wait_reply_max(reply: u32, max_ticks: u64, which: usize) -> Result<(), Errno> {
    svc_diag::count(svc_diag::WAITS);
    svc_diag::seen(1, crate::sched::current_pid(), crate::sched::current_tid(), which);
    if crate::ipc_port::port_has_message(reply) {
        clear_svc_wait();
        return Ok(());
    }
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let now_t = crate::time::ticks();
    let mut deadline = 0u64;
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                if t.svc_wait_since != 0 && now_t.saturating_sub(t.svc_wait_since) > max_ticks {
                    t.svc_wait_since = 0;
                    t.sleep_until = 0;
                    t.ipc_wait_kind = 0;
                    t.ipc_wait_id = 0;
                    t.state = crate::process::ThreadState::Running;
                    svc_diag::timeout(pid, tid, which);
                    return Err(Errno::EIO);
                }
                if t.svc_wait_since == 0 {
                    t.svc_wait_since = now_t;
                }
                let cap_ns = crate::time::deadline_ns_from_ticks(
                    t.svc_wait_since.saturating_add(max_ticks),
                );
                // 单次睡眠上限 10ms：醒来重放一次，顺便重查端口/超时起点。
                deadline = crate::time::now_ns().saturating_add(10_000_000).min(cap_ns);
                t.sleep_until = deadline;
                t.state = crate::process::ThreadState::Blocked;
                t.ipc_wait_kind = 7;
                t.ipc_wait_id = reply;
                crate::timer::cancel_for(pid, tid);
                crate::timer::add(deadline, pid, tid);
            }
        }
    }
    // 丢失唤醒防线：回复可能在"检查端口"与"置 Blocked"之间到达。
    if crate::ipc_port::port_has_message(reply) {
        crate::timer::cancel_for(pid, tid);
        crate::sched::rq_remove_all(pid, tid);
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = 0;
                t.svc_wait_since = 0;
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                t.state = crate::process::ThreadState::Running;
            }
        }
        return Ok(());
    }
    if let Some(owner) = service_owner(which) {
        crate::sync::lockdep::note_wait((pid, tid), (owner, 0));
    }
    svc_diag::seen(2, pid, tid, which);
    crate::sched::arm_timer_deadline_ns(deadline);
    let _nr = crate::syscall::block_and_restart_syscall();
    svc_diag::count(svc_diag::REPLAYS);
    crate::syscall::set_replay_nr(_nr as u32);
    Err(Errno::EIO)
}

/// service RPC 等待诊断：只统计、不做策略。串口可见（有上限），
/// 便于在 SMP 下确认"跨核完成/重复入队/丢失唤醒"是否真实存在。
pub mod svc_diag {
    use core::sync::atomic::{AtomicU32, Ordering};

    pub const WAITS: usize = 0;
    pub const REPLAYS: usize = 1;
    pub const CROSS_CPU: usize = 2;
    pub const TIMEOUTS: usize = 3;
    pub const LANES: usize = 4;

    static COUNTS: [AtomicU32; LANES] = [
        AtomicU32::new(0),
        AtomicU32::new(0),
        AtomicU32::new(0),
        AtomicU32::new(0),
    ];

    pub fn count(lane: usize) {
        if lane < LANES {
            COUNTS[lane].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn get(lane: usize) -> u32 {
        COUNTS.get(lane).map(|c| c.load(Ordering::Relaxed)).unwrap_or(0)
    }

    /// 前 16 次进入等待：证明无重放等待路径确实被服务 RPC 走到。
    /// `b` 的高 32 位是阶段（1=进入，2=需要真正 park），低 32 位是通道。
    pub fn seen(stage: u32, pid: u32, tid: u32, which: usize) {
        static SHOWN: AtomicU32 = AtomicU32::new(0);
        let n = SHOWN.fetch_add(1, Ordering::Relaxed);
        // 早期启动阶段的串口可能还没起来；除了前 8 次，再按 512 次采样，
        // 保证"启动后是否还在走无重放等待"可见。
        if n < 8 || (n % 512 == 0 && n / 512 < 8) {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                0x90,
                ((pid as u64) << 32) | tid as u64,
                ((stage as u64) << 32) | which as u64,
                crate::percpu::cpu_id() as u64,
            );
        }
    }

    /// 跨核唤醒（端口扫描在 cpu B 唤醒最后运行在 cpu A 的 RPC 等待者）。
    pub fn cross_cpu(pid: u32, tid: u32, from_cpu: u32, to_cpu: u32) {
        let n = COUNTS[CROSS_CPU].fetch_add(1, Ordering::Relaxed);
        if n < 32 {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                0x93,
                ((pid as u64) << 32) | tid as u64,
                from_cpu as u64,
                to_cpu as u64,
            );
        }
    }

    pub fn timeout(pid: u32, tid: u32, which: usize) {
        let n = COUNTS[TIMEOUTS].fetch_add(1, Ordering::Relaxed);
        if n < 16 {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                0x94,
                ((pid as u64) << 32) | tid as u64,
                which as u64,
                crate::time::ticks(),
            );
        }
    }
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
            if t.ipc_wait_kind == 7 {
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
            }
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

// -----------------------------------------------------------------------
// ServiceFs 节点属主表：/dev /sys 节点的 uid/gid/mode 覆盖属性。
// stat（lookup / svc_open_check）时应用；chmod/chown 写此表（服务
// 端无持久属性存储）。默认 0:0 + 服务端返回 mode；表内 mode_set
// 才覆盖 mode。设备组位授权（0660 root:<group>）留待下一期——
// 数据结构本期就位。
// -----------------------------------------------------------------------
static SERVICE_OWNERS: SpinLock<BTreeMap<(usize, [u8; 48]), NodeOwner>> =
    SpinLock::new(BTreeMap::new());

#[derive(Clone, Copy)]
struct NodeOwner {
    uid: u32,
    gid: u16,
    mode: u16,
    mode_set: bool,
}

fn owner_slot(which: usize, path: &str) -> Option<(usize, [u8; 48])> {
    let b = path.as_bytes();
    if b.len() > 48 {
        return None;
    }
    let mut key = [0u8; 48];
    key[..b.len()].copy_from_slice(b);
    Some((which, key))
}

/// 将属主表覆盖应用到一次 stat 结果（uid/gid 总是覆盖，mode 仅在
/// 表内显式设置过时覆盖）。
fn apply_owner(which: usize, path: &str, uid: &mut u32, gid: &mut u16, mode: &mut u16) {
    let Some(key) = owner_slot(which, path) else {
        return;
    };
    if let Some(o) = SERVICE_OWNERS.lock().get(&key) {
        *uid = o.uid;
        *gid = o.gid;
        if o.mode_set {
            *mode = o.mode;
        }
    }
}

// -----------------------------------------------------------------------
// ServiceFs — /dev 与 /sys 后端（一等 FileSystem 实现）
//
// 通过 devmgr 共享内存通道把请求转发给 devmgr（SVC_DEV）或 sysmgr（SVC_SYS）。
// 只读：所有可变操作返回 ReadOnly（EROFS）；symlink/readlink/mkfifo/
// hardlink 保持 FileSystem trait 默认（InvalidArg → EINVAL），与既有
// 行为一致。readdir 与 readdir_typed 都输出 [dtype=8][name]\n 前缀格式
// （服务条目为设备文件 DT_REG，历史行为，两入口同体）。
// -----------------------------------------------------------------------
pub struct ServiceFs {
    which: usize,
}

impl ServiceFs {
    /// devmgr 通道（/dev）。
    pub const DEV: ServiceFs = ServiceFs { which: SVC_DEV };
    /// sysmgr 通道（/sys）。
    pub const SYS: ServiceFs = ServiceFs { which: SVC_SYS };
}

impl FileSystem for ServiceFs {
    fn readonly(&self) -> bool {
        true
    }

    fn exists(&self, path: &str) -> bool {
        rpc(self.which, OP_EXISTS, path.as_bytes(), 0, &mut []).is_ok()
    }

    fn lookup(&self, path: &str) -> Result<Inode, FsError> {
        match rpc(self.which, OP_STAT, path.as_bytes(), 0, &mut []) {
            Ok((st, _)) => {
                let mut uid = 0u32;
                let mut gid = 0u16;
                let mut mode = st.mode;
                apply_owner(self.which, path, &mut uid, &mut gid, &mut mode);
                Ok(Inode {
                    ino: 0,
                    kind: if st.is_dir {
                        InodeKind::Directory
                    } else {
                        InodeKind::File
                    },
                    size: st.size,
                    nlink: 1,
                    uid,
                    gid,
                    mode,
                    ctime: st.ctime,
                    mtime: st.mtime,
                })
            }
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn is_dir(&self, path: &str) -> bool {
        rpc(self.which, OP_IS_DIR, path.as_bytes(), 0, &mut [])
            .map(|(st, _)| st.is_dir)
            .unwrap_or(false)
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        match rpc(self.which, OP_READ, path.as_bytes(), offset, buf) {
            Ok((_, n)) => Ok(n),
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn write_at(&self, path: &str, _offset: u64, data: &[u8]) -> Result<usize, FsError> {
        // OP_WRITE:语义由服务端决定(/dev/null 丢弃、信息节点拒绝)。
        // 写数据不经通道,offset 字段携带逻辑长度供服务端确认。
        match rpc(self.which, OP_WRITE, path.as_bytes(), data.len() as u64, &mut []) {
            Ok(_) => Ok(data.len()),
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        self.write_at(path, 0, data)
    }

    fn truncate(&self, path: &str, _len: u64) -> Result<(), FsError> {
        // 设备/服务节点:O_TRUNC 为无操作(POSIX 设备语义)。
        match rpc(self.which, OP_WRITE, path.as_bytes(), 0, &mut []) {
            Ok(_) => Ok(()),
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn create(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn unlink(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn mkdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn rmdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn rename(&self, _old: &str, _new: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError> {
        match owner_slot(self.which, path) {
            Some(key) => {
                let mut map = SERVICE_OWNERS.lock();
                let entry = map
                    .entry(key)
                    .or_insert(NodeOwner { uid: 0, gid: 0, mode: 0, mode_set: false });
                entry.mode = mode & 0o7777;
                entry.mode_set = true;
                Ok(())
            }
            None => Err(FsError::InvalidArg),
        }
    }

    fn set_times(&self, _path: &str, _atime: (u64, u32), _mtime: (u64, u32)) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn chown(&self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        match owner_slot(self.which, path) {
            Some(key) => {
                let mut map = SERVICE_OWNERS.lock();
                let entry = map
                    .entry(key)
                    .or_insert(NodeOwner { uid: 0, gid: 0, mode: 0, mode_set: false });
                if uid != u32::MAX {
                    entry.uid = uid;
                }
                if gid != u32::MAX {
                    entry.gid = gid as u16;
                }
                Ok(())
            }
            None => Err(FsError::InvalidArg),
        }
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        svc_readdir(self.which, path, start, out, false)
    }

    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        svc_readdir(self.which, path, start, out, true)
    }
}

/// 枚举服务目录：发 OP_READDIR rpc，把 "name\n" 列表转成
/// untyped = `name\n`；typed = `[dtype=8][ino=0][name]\n`，跳过前 start 项。
fn svc_readdir(which: usize, path: &str, start: usize, out: &mut [u8], typed: bool) -> (usize, usize) {
    let mut all = [0u8; RSP_DATA_MAX];
    match rpc(which, OP_READDIR, path.as_bytes(), 0, &mut all) {
        Ok((_, n)) => {
            let mut written = 0usize;
            let mut count = 0usize;
            let mut skipped = 0usize;
            let mut i = 0usize;
            while i < n {
                let e_start = i;
                while i < n && all[i] != b'\n' {
                    i += 1;
                }
                let e_len = i - e_start;
                if e_len > 0 {
                    if skipped < start {
                        skipped += 1;
                    } else {
                        let overhead = if typed { 10 } else { 1 };
                        if written + e_len + overhead > out.len() {
                            break;
                        }
                        if typed {
                            out[written] = 8; // DT_REG
                            written += 1;
                            out[written..written + 8].copy_from_slice(&0u64.to_le_bytes());
                            written += 8;
                        }
                        out[written..written + e_len].copy_from_slice(&all[e_start..i]);
                        written += e_len;
                        out[written] = b'\n';
                        written += 1;
                        count += 1;
                    }
                }
                if i < n {
                    i += 1;
                }
            }
            (written, count)
        }
        Err(_) => (0, 0),
    }
}

impl crate::vfs::mount::ServiceBackend for ServiceFs {
    fn which(&self) -> usize {
        self.which
    }

    fn open_check(&self, abs: &str) -> Result<VfsStat, Errno> {
        match rpc(self.which, OP_OPEN, abs.as_bytes(), 0, &mut []) {
            Ok((st, _)) => {
                let mut uid = 0u32;
                let mut gid = 0u16;
                let mut mode = st.mode;
                apply_owner(self.which, abs, &mut uid, &mut gid, &mut mode);
                Ok(VfsStat {
                    ino: 0,
                    size: st.size,
                    is_dir: st.is_dir,
                    kind: if st.is_dir {
                        crate::inode::InodeKind::Directory
                    } else {
                        crate::inode::InodeKind::File
                    },
                    nlink: 1,
                    dev: 0,
                    rdev: 0,
                    ctime: st.ctime,
                    mtime: st.mtime,
                    uid,
                    gid,
                    mode,
                })
            }
            Err(e) => Err(e),
        }
    }
}

/// 服务后端向下注册（V3）：VFS 不反向引用本模块。
pub fn register_backends() {
    use crate::fs_driver::FsBackend;
    use crate::vfs::mount::{register, Backend};

    fn dev_fs() -> &'static dyn FileSystem {
        &ServiceFs::DEV
    }
    fn dev_svc() -> &'static dyn crate::vfs::mount::ServiceBackend {
        &ServiceFs::DEV
    }
    fn sys_fs() -> &'static dyn FileSystem {
        &ServiceFs::SYS
    }
    fn sys_svc() -> &'static dyn crate::vfs::mount::ServiceBackend {
        &ServiceFs::SYS
    }

    register(
        FsBackend::Dev,
        Backend { fs: dev_fs, service: Some(dev_svc) },
    );
    register(
        FsBackend::Sys,
        Backend { fs: sys_fs, service: Some(sys_svc) },
    );
}
