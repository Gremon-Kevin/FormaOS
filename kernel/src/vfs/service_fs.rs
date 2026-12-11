// kernel/src/vfs/service_fs.rs — /dev 与 /sys 的 port 记录转发（Phase D）
//
// 设计（POSIX 兼容层）：程序访问 /dev、/sys 时由内核把请求以 port 消息
// 转发给对应的用户态服务进程：
//   /dev → devmgr（设备管理器，发布名 "svc:dev"）
//   /sys → sysmgr（系统服务管理器，发布名 "svc:sys"）
// 服务启动时创建请求端口（Message 纪律）并经 namespace 发布；内核 rpc()
// 经 ns_lookup 取裸 port id，port_enqueue 请求记录，caps[0] 携带
// PortSend(**本次请求私有的**回复端口) 能力；服务处理后经该能力发回响应
// 记录（RecordHeader.correlation 原样回带，内核兜底自检）。
//
// 同步语义：每个请求一条私有回复端口；在途请求按线程记账（Flight）。
// 等待使用**内核栈恢复**：把内核 RSP 存进一个 cs=0x08 的合成 TrapFrame，
// 回复入队唤醒后经统一出口 iretq 回内核，在本 syscall 的原栈继续解析响应，
// **不重放 syscall**（见 CONCURRENCY.md §7.2/§7.3）。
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
/// 默认等待上限（tick；PIT ~100Hz，500 ≈ 5s）。
const SVC_TIMEOUT_TICKS: u64 = 500;

static NEXT_CORR: AtomicU64 = AtomicU64::new(1);

/// 在途请求（**按线程**记账，不是按通道）。
///
/// 每个请求有自己的回复端口：请求帧的 caps[0] 携带该端口的 PortSend 能力，
/// 服务只能回到请求者自己的端口。因此
///   * 多个进程/线程可以同时在同一通道上发 RPC，互不抢消息；
///   * 迟到响应只会落在一个已经关闭/无人读的端口上，不会污染别人的调用；
///   * correlation 只用于兜底自检（同一端口只可能有一条响应）。
///
/// syscall 不再重放；这条记录保证同一线程同一时刻只有一个在途请求，
/// 并且等待/解析始终指向它自己的回复端口。
#[derive(Clone)]
struct Flight {
    pid: u32,
    tid: u32,
    /// 线程内核栈顶：线程槽复用后该值不同，用于丢弃前任遗留记录。
    kstack: u64,
    reply: u32,
    corr: u64,
    op: u8,
    off: u64,
    path: [u8; PATH_LEN],
    path_len: u16,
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

static FLIGHTS: SpinLock<Vec<Flight>> = SpinLock::new(Vec::new());

fn flight_key() -> (u32, u32, u64) {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let kstack = crate::process::with_thread(pid, tid, |t| t.kernel_stack_top).unwrap_or(0);
    (pid, tid, kstack)
}

fn flight_find(pid: u32, tid: u32, kstack: u64) -> Option<Flight> {
    if pid == 0 {
        return None;
    }
    FLIGHTS
        .lock()
        .iter()
        .find(|f| f.pid == pid && f.tid == tid && f.kstack == kstack)
        .cloned()
}

fn flight_remove(pid: u32, tid: u32, kstack: u64) -> Option<Flight> {
    let mut v = FLIGHTS.lock();
    let i = v
        .iter()
        .position(|f| f.pid == pid && f.tid == tid && f.kstack == kstack)?;
    Some(v.remove(i))
}

/// 本次 RPC 结束（成功/失败/超时都走）：取走在途记录并关闭回复端口读端。
///
/// 端口可能还被服务端持有写引用（请求尚未被处理）：关闭读端后它的回复会
/// 得到 EPIPE，等它关闭写引用时端口自然释放。
fn finish_flight(pid: u32, tid: u32, kstack: u64) {
    if let Some(f) = flight_remove(pid, tid, kstack) {
        crate::ipc_port::port_close_recv(f.reply);
    }
    unsafe { clear_svc_wait(); }
    crate::sync::lockdep::clear_wait((pid, tid));
}

/// boot 初始化。
pub fn init() {
    // 句柄表第一块在进入用户态之前就分配好：open 走的是 syscall 路径
    // （IF=0），别让它第一次调用时才从内核堆拿一块 100+ KiB 的槽数组。
    crate::vfs::init_table();
    // V3：服务向下注册 /dev、/sys；VFS 只查表。
    register_backends();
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
    let Some(reply) = crate::ipc_port::port_create_with_class(crate::ipc_port::RtClass::Control)
    else {
        return false;
    };
    let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
    let msg = build_native_request(
        abi::ipc::SVC_OP_BUNDLE_REAP,
        &[],
        instance as u64,
        0,
        corr,
        reply,
    );
    let ok = crate::ipc_port::port_enqueue(svc, msg).is_ok();
    // 不等回复：读端立即关闭；服务端稍后回复会得到 EPIPE，写引用释放后
    // 端口自然回收。
    crate::ipc_port::port_close_recv(reply);
    crate::ipc_port::port_close_send(reply);
    ok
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
/// 每个请求一条私有回复端口；本线程的在途请求记录在 `Flight` 中，syscall
/// 重放时复用原端口继续等（不重发请求）。

/// 建一条私有回复端口（0 = 失败）。
fn reply_open() -> Option<u32> {
    crate::ipc_port::port_create_with_class(crate::ipc_port::RtClass::Control)
}

/// 请求已入队：消息里的 caps[0] 已有自己的 send 引用，撤掉创建者那份。
fn reply_sent(reply: u32) {
    crate::ipc_port::port_close_send(reply);
}

/// 在途请求超时：丢弃记录与端口，返回 EIO（不走重放）。
fn flight_expired(f: &Flight, which: usize) -> Result<(SvcStat, usize), Errno> {
    crate::diag::emit(
        crate::diag::Domain::Vfs,
        0x50,
        ((which as u64) << 32) | f.op as u64,
        crate::time::ticks().saturating_sub(f.tick),
        f.corr,
    );
    finish_flight(f.pid, f.tid, f.kstack);
    Err(Errno::EIO)
}

/// 等待返回错误：只有"真的超过总时限"才丢弃在途记录；被唤醒重放
/// （`block_and_restart_syscall` + 回退 RIP）必须保留记录，重入时复用原端口。
fn wait_failed(f: &Flight, max_ticks: u64, e: Errno) -> Errno {
    if crate::time::ticks().saturating_sub(f.tick) > max_ticks {
        finish_flight(f.pid, f.tid, f.kstack);
    }
    e
}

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
    loop {
    let key = flight_key();
    let (pid, tid, kstack) = key;
    
    if let Some(f) = flight_find(pid, tid, kstack) {
        
        let same = !f.native
            && !f.payload
            && f.op == op
            && f.off == offset
            && f.path_len as usize == path.len()
            && f.path[..path.len()] == *path;
        // 同一线程已有在途请求：只等它自己的回复端口（重放时会重新走到这里）。
        if same && crate::ipc_port::port_has_message(f.reply) {
            
            if let Some(msg) = crate::ipc_port::port_dequeue(f.reply) {
                match parse_response(&msg.data, out, Some(f.corr)) {
                    Ok((st, n)) => {
                        
                        if cacheable(op) {
                            cache_store(which, op, path, &st);
                        }
                        finish_flight(pid, tid, kstack);
                        return Ok((st, n));
                    }
                    // 私有端口上不应出现别的 correlation；真出现就丢弃重等。
                    Err(Errno::EINVAL) => {}
                    Err(e) => {
                        finish_flight(pid, tid, kstack);
                        return Err(e);
                    }
                }
            }
        }
        if crate::time::ticks().saturating_sub(f.tick) > SVC_TIMEOUT_TICKS {
            return flight_expired(&f, which);
        }
        if !same {
            // 同一线程的另一个调用点（嵌套/重入）：等它收敛后重试。
            
            match unsafe { svc_wait_reply_max(f.reply, SVC_TIMEOUT_TICKS, which) } {
                Ok(()) => continue,
                Err(e) => return Err(wait_failed(&f, SVC_TIMEOUT_TICKS, e)),
            }
        }
        
        match unsafe { svc_wait_reply_max(f.reply, SVC_TIMEOUT_TICKS, which) } {
            Ok(()) => continue,
            Err(e) => return Err(wait_failed(&f, SVC_TIMEOUT_TICKS, e)),
        }
    }

    // 全新提交。
    let svc = match service_port(which) {
        Some(p) => p,
        None => {
            static SHOWN: core::sync::atomic::AtomicU32 =
                core::sync::atomic::AtomicU32::new(0);
            if SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                crate::diag::emit(
                    crate::diag::Domain::Vfs,
                    0x55,
                    which as u64,
                    crate::time::ticks(),
                    crate::sched::current_pid() as u64,
                );
            }
            return Err(Errno::ENOENT);
        }
    };
    let reply = reply_open().ok_or(Errno::EAGAIN)?;
    let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
    let resp_max = out.len().min(RSP_DATA_MAX) as u16;
    let msg = build_request(op, path, offset, resp_max, corr, reply);
    if crate::ipc_port::port_enqueue(svc, msg).is_err() {
        // 服务端口已失效（服务退出）→ ENOENT；服务死亡已由 sysmgr 上报。
        crate::ipc_port::port_close_recv(reply);
        crate::ipc_port::port_close_send(reply);
        return Err(Errno::ENOENT);
    }
    reply_sent(reply);
    
    let mut p = [0u8; PATH_LEN];
    p[..path.len()].copy_from_slice(path);
    FLIGHTS.lock().push(Flight {
        pid,
        tid,
        kstack,
        reply,
        corr,
        op,
        off: offset,
        path: p,
        path_len: path.len() as u16,
        native: false,
        payload: false,
        what: 0,
        a0: 0,
        a1: 0,
        payload_hash: 0,
        payload_len: 0,
        tick: crate::time::ticks(),
    });
    // 提交后回到循环顶部：下一轮用 Flight 找到本请求并等待/收取。
    continue;
    }
}

/// 原生请求/分块响应（FPM 专用；按线程的在途记录 + 私有回复端口）。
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
    loop {
    let (pid, tid, kstack) = flight_key();
    if let Some(f) = flight_find(pid, tid, kstack) {
        let same = f.native
            && !f.payload
            && f.what == what
            && f.a0 == a0
            && f.a1 == a1
            && f.path_len as usize == name.len()
            && f.path[..name.len()] == *name;
        if same && crate::ipc_port::port_has_message(f.reply) {
            if let Some(msg) = crate::ipc_port::port_dequeue(f.reply) {
                match parse_bulk_response(&msg.data, out, Some(f.corr)) {
                    Ok(result) => {
                        finish_flight(pid, tid, kstack);
                        return Ok(result);
                    }
                    Err(Errno::EINVAL) => {}
                    Err(e) => {
                        finish_flight(pid, tid, kstack);
                        return Err(e);
                    }
                }
            }
        }
        if crate::time::ticks().saturating_sub(f.tick) > SVC_TIMEOUT_TICKS {
            finish_flight(pid, tid, kstack);
            return Err(Errno::EIO);
        }
        match unsafe { svc_wait_reply_max(f.reply, SVC_TIMEOUT_TICKS, which) } {
            Ok(()) => continue,
            Err(e) => return Err(wait_failed(&f, SVC_TIMEOUT_TICKS, e)),
        }
    }
    let svc = service_port(which).ok_or(Errno::ENOENT)?;
    let reply = reply_open().ok_or(Errno::EAGAIN)?;
    let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
    let msg = build_native_request(what, name, a0, a1, corr, reply);
    if crate::ipc_port::port_enqueue(svc, msg).is_err() {
        crate::ipc_port::port_close_recv(reply);
        crate::ipc_port::port_close_send(reply);
        return Err(Errno::ENOENT);
    }
    reply_sent(reply);
    let mut p = [0u8; PATH_LEN];
    p[..name.len()].copy_from_slice(name);
    FLIGHTS.lock().push(Flight {
        pid,
        tid,
        kstack,
        reply,
        corr,
        op: 0,
        off: 0,
        path: p,
        path_len: name.len() as u16,
        native: true,
        payload: false,
        what,
        a0,
        a1,
        payload_hash: 0,
        payload_len: 0,
        tick: crate::time::ticks(),
    });
    continue;
    }
}

/// 裸 payload 请求/分块响应（FPM 写路径；路径可超过 64 字节）。
pub fn rpc_payload(
    which: usize,
    what: u32,
    payload: &[u8],
    out: &mut [u8],
) -> Result<(u32, usize), Errno> {
    rpc_payload_timeout(which, what, payload, out, SVC_TIMEOUT_TICKS)
}

/// 与 rpc_payload 相同，但允许调用方指定超时（FPM 的 verify/install 会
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
    loop {
    let (pid, tid, kstack) = flight_key();
    if let Some(f) = flight_find(pid, tid, kstack) {
        let same = f.payload
            && f.what == what
            && f.payload_hash == hash
            && f.payload_len == payload.len();
        if same && crate::ipc_port::port_has_message(f.reply) {
            if let Some(msg) = crate::ipc_port::port_dequeue(f.reply) {
                match parse_bulk_response(&msg.data, out, Some(f.corr)) {
                    Ok(result) => {
                        finish_flight(pid, tid, kstack);
                        return Ok(result);
                    }
                    Err(Errno::EINVAL) => {}
                    Err(e) => {
                        finish_flight(pid, tid, kstack);
                        return Err(e);
                    }
                }
            }
        }
        if crate::time::ticks().saturating_sub(f.tick) > timeout_ticks {
            finish_flight(pid, tid, kstack);
            return Err(Errno::EIO);
        }
        match unsafe { svc_wait_reply_max(f.reply, timeout_ticks, which) } {
            Ok(()) => continue,
            Err(e) => return Err(wait_failed(&f, timeout_ticks, e)),
        }
    }
    let svc = service_port(which).ok_or(Errno::ENOENT)?;
    let reply = reply_open().ok_or(Errno::EAGAIN)?;
    let corr = NEXT_CORR.fetch_add(1, Ordering::Relaxed);
    let msg = build_payload_request(what, payload, corr, reply);
    if crate::ipc_port::port_enqueue(svc, msg).is_err() {
        crate::ipc_port::port_close_recv(reply);
        crate::ipc_port::port_close_send(reply);
        return Err(Errno::ENOENT);
    }
    reply_sent(reply);
    FLIGHTS.lock().push(Flight {
        pid,
        tid,
        kstack,
        reply,
        corr,
        op: 0,
        off: 0,
        path: [0u8; PATH_LEN],
        path_len: 0,
        native: false,
        payload: true,
        what,
        a0: 0,
        a1: 0,
        payload_hash: hash,
        payload_len: payload.len(),
        tick: crate::time::ticks(),
    });
    continue;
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
        sender: 0,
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
        sender: 0,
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
        sender: 0,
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

/// 等待回复端口出现消息：内核栈内阻塞，不重放 syscall。
///
/// 本请求有独占的回复端口（Flight），所以这里只等服务把响应发回来：
///   1. 登记 (kind=7, reply, 死线) 并 park（state=Blocked、出队）；
///   2. 调用 park_kernel_switch() 把内核 RSP 存进一个 cs=0x08 的合成
///      TrapFrame 后切走；
///   3. 回复入队时端口唤醒路径置 Runnable；被调度回来时经统一出口 iretq
///      到 forma_kernel_resume_iret，恢复内核栈并从第 2 步之后继续。
///
/// 切走会覆盖内核栈顶的**用户** TrapFrame（合成帧占同一槽位），因此在第一
/// 次切走前把用户帧拷到本函数栈上，每次恢复后写回。
unsafe fn svc_wait_reply_max(reply: u32, max_ticks: u64, which: usize) -> Result<(), Errno> {
    use crate::idt::TrapFrame;
    svc_diag::count(svc_diag::WAITS);
    svc_diag::seen(1, crate::sched::current_pid(), crate::sched::current_tid(), which);
    if crate::ipc_port::port_has_message(reply) {
        clear_svc_wait();
        return Ok(());
    }
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let now_t = crate::time::ticks();
    let cap_ns = crate::time::deadline_ns_from_ticks(now_t.saturating_add(max_ticks));
    let _ = crate::process::with_thread(pid, tid, |t| {
        t.svc_wait_since = now_t;
    });
    if let Some(owner) = service_owner(which) {
        crate::sync::lockdep::note_wait((pid, tid), (owner, 0));
    }

    // 用户 TrapFrame 备份（切走后槽位被合成帧覆盖）。
    let frame_ptr = crate::percpu::current_trapframe();
    let mut user_frame: TrapFrame = unsafe { core::mem::zeroed() };
    if frame_ptr != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame_ptr as *const TrapFrame,
                &mut user_frame as *mut TrapFrame,
                1,
            );
        }
        crate::idt::note_bad_ss(4, &user_frame as *const TrapFrame);
    }

    loop {
        if crate::ipc_port::port_has_message(reply) {
            clear_svc_wait();
            return Ok(());
        }
        if crate::time::now_ns() >= cap_ns {
            svc_diag::timeout(pid, tid, which);
            clear_svc_wait();
            return Err(Errno::EIO);
        }
        // 登记等待元数据（端口入队扫描按 kind=7 + wait_id 精确唤醒）。
        let _ = crate::process::with_thread(pid, tid, |t| {
            t.ipc_wait_kind = 7;
            t.ipc_wait_id = reply;
            t.sleep_until = cap_ns;
        });
        crate::timer::cancel_for(pid, tid);
        crate::timer::add(cap_ns, pid, tid);
        crate::sched::arm_timer_deadline_ns(cap_ns);

        // park 前先标 in_transit：别的核在切换完成前不得用旧帧恢复本线程。
        crate::sched::mark_transit_switch();
        if !crate::sched::park_current_prepare() {
            // 唤醒已先到：线程已是 Runnable/入队，撤销标记后重试。
            crate::sched::cancel_transit_switch();
            continue;
        }
        // park 与真正切走之间：回复可能已到，先自检，避免白切一次。
        if crate::ipc_port::port_has_message(reply) {
            let _ = crate::process::with_thread(pid, tid, |t| {
                t.state = crate::process::ThreadState::Running;
            });
            crate::sched::rq_remove_all(pid, tid);
            crate::sched::cancel_transit_switch();
            clear_svc_wait();
            return Ok(());
        }
        svc_diag::seen(2, pid, tid, which);
        crate::sched::park_kernel_switch();
        // 被唤醒并恢复到这里：把用户帧写回栈顶槽位，继续本 syscall。
        if frame_ptr != 0 {
            crate::idt::note_bad_ss(5, &user_frame as *const TrapFrame);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    &user_frame as *const TrapFrame,
                    frame_ptr as *mut TrapFrame,
                    1,
                );
                crate::syscall::set_current_trapframe(frame_ptr);
            }
        }
    }
}

/// service RPC 等待诊断：只统计、不做策略。串口可见（有上限），
/// 便于在 SMP 下确认"跨核完成/重复入队/丢失唤醒"是否真实存在。
pub mod svc_diag {
    use core::sync::atomic::{AtomicU32, Ordering};

    pub const WAITS: usize = 0;
    pub const PARK_SWITCH: usize = 1;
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
