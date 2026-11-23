#![feature(restricted_std)]

//! fpmd — FPM 只读查询服务（svc:fpm）。
//!
//! 阶段 C2b：把 SYS_BUNDLE_QUERY / SYS_BUNDLE_LIST 的数据面搬到用户态。
//! 内核在 `channel_ready(SVC_FPM)` 时转发到本服务，服务不在时回退内核注册表。
//!
//! 本服务**无状态**：每次请求重新读 `/Config/fpm/registry.db`，因此内核侧
//! 的写入（install/uninstall/...）立即可见，不存在双写者。
//!
//! 协议：RecordHeader + SvcNativeReq → RecordHeader + SvcBulkRsp + 分块数据。
//! 记录编码由 `bundle-core::record` 提供（与内核同一实现）。

use core::mem::size_of;
use std::io::Write;
use std::sync::Mutex;

use abi::ipc;
use bundle_core::entry::BundleRegistry;
use bundle_core::entry::{
    FLAG_ORPHANED, FLAG_PENDING_UNINSTALL, TYPE_APP, TYPE_RUNTIME,
};
use bundle_core::fs::{Fs, Stat};
use bundle_core::tx::{self, TxState};
use libsystem::api;

const REGISTRY_PATH: &str = "/Config/fpm/registry.db";
const ENOENT: i32 = -2;
const EIO: i32 = -5;
const ENOMEM: i32 = -12;
const ENOSYS: i32 = -38;

fn key_bytes(name: &[u8; 64]) -> &[u8] {
    let end = name.iter().position(|&b| b == 0).unwrap_or(64);
    &name[..end]
}

fn load_registry() -> Option<bundle_core::entry::BundleRegistry> {
    // VFS 页缓存在大文件/并发读下偶发短读或坏帧：短暂重试后再判定失败。
    for attempt in 0..6 {
        match std::fs::read(REGISTRY_PATH) {
            Ok(bytes) if !bytes.is_empty() => {
                match bundle_core::codec::decode_registry(&bytes) {
                    Ok(reg) => return Some(reg),
                    Err(e) => {
                        if attempt == 5 {
                            println!("[fpmd] registry decode failed: {:?} len={}", e, bytes.len());
                        }
                    }
                }
            }
            // 文件缺失 = 空注册表（boot 早期/最小镜像）。
            Ok(_) => return Some(bundle_core::entry::BundleRegistry::new()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Some(bundle_core::entry::BundleRegistry::new())
            }
            Err(e) => {
                if attempt == 5 {
                    println!("[fpmd] registry read failed: {}", e);
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    None
}

fn send_reply(
    reply: u32,
    req: &ipc::RecordHeader,
    err: i32,
    total: u32,
    offset: u32,
    data: &[u8],
) {
    let mut frame = [0u8; ipc::SVC_BULK_FRAME];
    let hdr = ipc::RecordHeader {
        magic: ipc::REC_MAGIC,
        flags: 0,
        what: req.what,
        _pad: 0,
        correlation: req.correlation,
        reply_to: 0,
        reserved: 0,
    };
    let body = ipc::SvcBulkRsp { err, total, offset, _pad: 0 };
    let n = data.len().min(ipc::SVC_BULK_DATA_MAX);
    unsafe {
        core::ptr::copy_nonoverlapping(
            &hdr as *const ipc::RecordHeader as *const u8,
            frame.as_mut_ptr(),
            ipc::REC_HDR_SIZE,
        );
        core::ptr::copy_nonoverlapping(
            &body as *const ipc::SvcBulkRsp as *const u8,
            frame.as_mut_ptr().add(ipc::REC_HDR_SIZE),
            size_of::<ipc::SvcBulkRsp>(),
        );
        core::ptr::copy_nonoverlapping(
            data.as_ptr(),
            frame
                .as_mut_ptr()
                .add(ipc::REC_HDR_SIZE + size_of::<ipc::SvcBulkRsp>()),
            n,
        );
    }
    let used = ipc::REC_HDR_SIZE + size_of::<ipc::SvcBulkRsp>() + n;
    unsafe {
        api::port_send(
            reply as i64,
            frame.as_ptr(),
            used,
            core::ptr::null(),
            0,
        );
    }
}

fn reply_chunk(
    reply: u32,
    req: &ipc::RecordHeader,
    bytes: &[u8],
    offset: u32,
) {
    let off = offset as usize;
    if off > bytes.len() {
        send_reply(reply, req, EIO, bytes.len() as u32, offset, &[]);
        return;
    }
    let end = (off + ipc::SVC_BULK_DATA_MAX).min(bytes.len());
    send_reply(reply, req, 0, bytes.len() as u32, offset, &bytes[off..end]);
}

fn load_trust() -> Option<bundle_core::trust::TrustSnapshot> {
    let raw = std::fs::read("/Config/fpm/trust/trust.json").ok()?;
    let mut snapshot = bundle_core::trust::parse_snapshot(&raw)?;
    if let Ok(revocation) = std::fs::read("/Config/fpm/revocation.snapshot") {
        bundle_core::trust::merge_revocations(&mut snapshot, &revocation);
    }
    Some(snapshot)
}

fn persist(reg: &mut BundleRegistry) -> Result<(), i32> {
    reg.sequence = reg.sequence.saturating_add(1);
    let bytes = bundle_core::codec::encode_registry(reg);
    let tmp = "/Config/fpm/registry.db.tmp";
    {
        // 写完先 fsync 再 rename：内核在 commit RPC 回复后立刻重读注册表，
        // 只写进用户侧缓冲/未落盘时会让它读到旧的或短的文件（现场：
        // `fpm install` 偶发 `kernel commit failed: EIO`）。
        let mut f = std::fs::File::create(tmp).map_err(|_| bundle_core::errno::EIO)?;
        f.write_all(&bytes).map_err(|_| bundle_core::errno::EIO)?;
        f.sync_all().map_err(|_| bundle_core::errno::EIO)?;
    }
    std::fs::rename(tmp, REGISTRY_PATH).map_err(|_| bundle_core::errno::EIO)
}

struct StdFs;

impl Fs for StdFs {
    fn stat(&self, path: &str) -> Option<Stat> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some(Stat { size: meta.len(), is_dir: meta.is_dir(), mtime })
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Option<usize> {
        // pread 不依赖文件偏移：RedoxFS 的 std seek 在大文件上不可靠，
        // 会导致哈希循环读到同一段数据（表现为 verify 永不结束）。
        use std::os::unix::fs::FileExt;
        let size = std::fs::metadata(path).ok()?.len();
        if offset >= size {
            return Some(0);
        }
        let file = std::fs::File::open(path).ok()?;
        let mut total = 0usize;
        while total < buf.len() {
            match file.read_at(&mut buf[total..], offset + total as u64) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => return None,
            }
        }
        Some(total)
    }

    fn readdir_typed(&self, path: &str, start: usize, buf: &mut [u8]) -> (usize, usize) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return (0, 0);
        };
        let mut items: Vec<(u8, String)> = Vec::new();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            let Ok(kind) = entry.file_type() else { continue };
            let tag = if kind.is_dir() {
                4
            } else if kind.is_symlink() {
                10
            } else if kind.is_file() {
                8
            } else {
                0
            };
            items.push((tag, name));
        }
        items.sort_by(|a, b| a.1.cmp(&b.1));
        let mut written = 0usize;
        let mut emitted = 0usize;
        for (tag, name) in items.iter().skip(start) {
            let need = 1 + name.len() + 1;
            if written + need > buf.len() {
                break;
            }
            buf[written] = *tag;
            written += 1;
            buf[written..written + name.len()].copy_from_slice(name.as_bytes());
            written += name.len();
            buf[written] = b'\n';
            written += 1;
            emitted += 1;
        }
        (written, emitted)
    }

    fn readlink(&self, path: &str, buf: &mut [u8]) -> Option<usize> {
        let target = std::fs::read_link(path).ok()?;
        let bytes = target.to_str()?.as_bytes();
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        Some(n)
    }
}

static TX: Mutex<TxState> = Mutex::new(TxState::new());

// ---- 内核 → fpmd 的收尾事件（PendingUninstall refcount 归零）----
// prepare→commit 之间不能改注册表；事件先入队，事务关闭后统一处理。
static TX_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static REAP_IDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

// ---- 系统升级租约（唯一 owner 是 fpmd；内核只透传调用者 pid）----
const LEASE_MS: u64 = 10 * 60 * 1000;
struct LeaseEntry {
    pid: u32,
    update_id: String,
    expires_ms: u64,
}
static LEASES: Mutex<Vec<LeaseEntry>> = Mutex::new(Vec::new());

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn lease_ok(pid: u32) -> bool {
    let now = now_ms();
    let mut leases = LEASES.lock().unwrap();
    leases.retain(|lease| lease.expires_ms > now);
    leases.iter().any(|lease| lease.pid == pid)
}

fn lease_grant(pid: u32, update_id: &str) -> Result<(), i32> {
    let mut leases = LEASES.lock().unwrap();
    let now = now_ms();
    leases.retain(|lease| lease.expires_ms > now);
    // pid=0：init 在 fork 前授予“下一个子进程”。fpmd 无法观察 fork，
    // 退化为对 PID 1 的短租约（仅 init 自己会用到该形态）。
    let target = if pid == 0 { 1 } else { pid };
    leases.retain(|lease| lease.pid != target);
    leases.push(LeaseEntry {
        pid: target,
        update_id: String::from(update_id),
        expires_ms: now + LEASE_MS,
    });
    Ok(())
}

fn lease_revoke(pid: u32) {
    let mut leases = LEASES.lock().unwrap();
    if pid == 0 {
        leases.clear();
    } else {
        leases.retain(|lease| lease.pid != pid);
    }
}

fn authorized(caller_pid: u32) -> bool {
    caller_pid == 1 || lease_ok(caller_pid)
}

/// fpmd 侧卸载收尾（C3 后唯一实现）：递减 runtime 依赖并删除条目。
fn finalize(reg: &mut BundleRegistry, id: u32) -> Option<Vec<u32>> {
    let (type_, runtime_ids, dep_count) = match reg.by_id(id) {
        Some(entry) => (
            entry.type_,
            entry.resolved_runtime_ids.clone(),
            entry.dep_count,
        ),
        None => return None,
    };
    if type_ == TYPE_RUNTIME && dep_count != 0 {
        return None;
    }
    let mut orphans = Vec::new();
    if type_ == TYPE_APP {
        for rid in runtime_ids {
            if let Some(rt) = reg.by_id_mut(rid) {
                let was = rt.dep_count;
                rt.dep_count = rt.dep_count.saturating_sub(1);
                if was > 0 && rt.dep_count == 0 {
                    rt.flags |= FLAG_ORPHANED;
                    orphans.push(rid);
                }
            }
        }
    }
    if reg.remove(id) {
        Some(orphans)
    } else {
        None
    }
}

fn remove_user_tree(path: &str) {
    if path.starts_with("/Apps/user/") || path.starts_with("/Runtimes/") {
        let _ = std::fs::remove_dir_all(path);
    }
}

fn fpm_path(req: &ipc::SvcFpmReq) -> Option<&str> {
    let len = (req.path_len as usize).min(ipc::SVC_FPM_PATH_MAX);
    core::str::from_utf8(&req.path[..len]).ok()
}

fn handle_prepare(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    if raw.len() < size_of::<ipc::SvcFpmReq>() {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    }
    let body = unsafe { &*(raw.as_ptr() as *const ipc::SvcFpmReq) };
    let Some(path) = fpm_path(body) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let reg = load_registry().unwrap_or_else(BundleRegistry::new);
    let trust = load_trust();
    let mut tx = TX.lock().unwrap();
    match tx::prepare(&StdFs, &reg, trust.as_ref(), &mut tx, path) {
        Ok(token) => {
            TX_OPEN.store(true, std::sync::atomic::Ordering::Release);
            send_reply(reply, req, 0, 8, 0, &token.to_le_bytes())
        }
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle_commit(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    if raw.len() < size_of::<ipc::SvcFpmReq>() {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    }
    let body = unsafe { &*(raw.as_ptr() as *const ipc::SvcFpmReq) };
    let Some(path) = fpm_path(body) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let mut reg = load_registry().unwrap_or_else(BundleRegistry::new);
    let mut tx = TX.lock().unwrap();
    let mut p = |reg: &mut BundleRegistry| persist(reg);
    let result = tx::commit(&StdFs, &mut reg, &mut tx, body.arg0, path, &mut p);
    TX_OPEN.store(false, std::sync::atomic::Ordering::Release);
    match result {
        Ok(id) => send_reply(reply, req, 0, 4, 0, &id.to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn req_body<'a>(raw: &'a [u8]) -> Option<&'a ipc::SvcFpmReq> {
    if raw.len() < size_of::<ipc::SvcFpmReq>() {
        return None;
    }
    Some(unsafe { &*(raw.as_ptr() as *const ipc::SvcFpmReq) })
}

fn handle_uninstall(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let id = body.arg0 as u32;
    let refcount = body.arg1 as u32;
    let mut reg = match load_registry() {
        Some(reg) => reg,
        None => {
            send_reply(reply, req, EIO, 0, 0, &[]);
            return;
        }
    };
    let (status, orphans) = {
        let Some(entry) = reg.by_id(id) else {
            send_reply(reply, req, ENOENT, 0, 0, &[]);
            return;
        };
        if entry.is_system() {
            send_reply(reply, req, bundle_core::errno::EPERM, 0, 0, &[]);
            return;
        }
        if entry.type_ == TYPE_RUNTIME && entry.dep_count != 0 {
            send_reply(reply, req, bundle_core::errno::EBUSY, 0, 0, &[]);
            return;
        }
        if entry.type_ == TYPE_APP && refcount != 0 {
            if let Some(target) = reg.by_id_mut(id) {
                target.flags |= FLAG_PENDING_UNINSTALL;
            }
            (1i32, Vec::new())
        } else {
            let path = entry.path.clone();
            match finalize(&mut reg, id) {
                Some(orphans) => {
                    remove_user_tree(&path);
                    (0i32, orphans)
                }
                None => {
                    send_reply(reply, req, bundle_core::errno::EBUSY, 0, 0, &[]);
                    return;
                }
            }
        }
    };
    if persist(&mut reg).is_err() {
        send_reply(reply, req, EIO, 0, 0, &[]);
        return;
    }
    let mut out = std::vec::Vec::with_capacity(8 + orphans.len() * 4);
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(&(orphans.len() as u32).to_le_bytes());
    for orphan in &orphans {
        out.extend_from_slice(&orphan.to_le_bytes());
    }
    send_reply(reply, req, 0, out.len() as u32, 0, &out);
}

fn handle_reap(raw: &[u8]) {
    // 内核单向事件：arg0 = 实例 id。prepare→commit 事务期间不落地，
    // 由 flush_reaps 在事务关闭后统一处理。
    if raw.len() < size_of::<ipc::SvcNativeReq>() {
        return;
    }
    let body = unsafe { &*(raw.as_ptr() as *const ipc::SvcNativeReq) };
    REAP_IDS.lock().unwrap().push(body.arg0 as u32);
}

fn flush_reaps() {
    if TX_OPEN.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let ids: Vec<u32> = {
        let mut q = REAP_IDS.lock().unwrap();
        if q.is_empty() {
            return;
        }
        core::mem::take(&mut *q)
    };
    let Some(mut reg) = load_registry() else {
        return;
    };
    let mut changed = false;
    for id in ids {
        let Some(entry) = reg.by_id(id) else {
            continue;
        };
        if !entry.is_pending_uninstall() || entry.process_refcount != 0 {
            continue;
        }
        let path = entry.path.clone();
        if finalize(&mut reg, id).is_some() {
            remove_user_tree(&path);
            changed = true;
        }
    }
    if changed {
        let _ = persist(&mut reg);
    }
}

fn handle_verify(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let Some(reg) = load_registry() else {
        send_reply(reply, req, EIO, 0, 0, &[]);
        return;
    };
    let id = body.arg0 as u32;
    let reason = match reg.by_id(id) {
        None => String::from("no such bundle"),
        Some(entry) => match tx::verify_installed(&StdFs, &reg, entry) {
            Ok(()) => String::from("ok"),
            Err((reason, path)) => format!("{}: {}", reason, path),
        },
    };
    let valid = if reason == "ok" { 1u8 } else { 0u8 };
    let mut out = std::vec::Vec::new();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.push(valid);
    out.extend_from_slice(&(reason.len() as u32).to_le_bytes());
    out.extend_from_slice(reason.as_bytes());
    let total = out.len() as u32;
    out[0..4].copy_from_slice(&total.to_le_bytes());
    send_reply(reply, req, 0, total, 0, &out);
}

fn handle_set_flags(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let mut reg = match load_registry() {
        Some(reg) => reg,
        None => {
            send_reply(reply, req, EIO, 0, 0, &[]);
            return;
        }
    };
    let mask = (body.arg1 >> 32) as u32;
    let value = body.arg1 as u32;
    if !reg.set_flags(body.arg0 as u32, mask, value) {
        send_reply(reply, req, ENOENT, 0, 0, &[]);
        return;
    }
    match persist(&mut reg) {
        Ok(()) => send_reply(reply, req, 0, 4, 0, &0i32.to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle_set_active(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let mut reg = match load_registry() {
        Some(reg) => reg,
        None => {
            send_reply(reply, req, EIO, 0, 0, &[]);
            return;
        }
    };
    let id = body.arg0 as u32;
    let Some(entry) = reg.by_id(id) else {
        send_reply(reply, req, ENOENT, 0, 0, &[]);
        return;
    };
    if entry.type_ != TYPE_APP || entry.is_system() {
        send_reply(reply, req, bundle_core::errno::EPERM, 0, 0, &[]);
        return;
    }
    let bundle_id = entry.bundle_id.clone();
    reg.set_active(&bundle_id, id);
    match persist(&mut reg) {
        Ok(()) => send_reply(reply, req, 0, 4, 0, &0i32.to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle_set_runtime(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let count = body.path_len as usize / 4;
    if count > 32 || body.path_len as usize % 4 != 0 {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    }
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        let at = index * 4;
        ids.push(u32::from_le_bytes([
            body.path[at],
            body.path[at + 1],
            body.path[at + 2],
            body.path[at + 3],
        ]));
    }
    let mut reg = match load_registry() {
        Some(reg) => reg,
        None => {
            send_reply(reply, req, EIO, 0, 0, &[]);
            return;
        }
    };
    let app_id = body.arg0 as u32;
    let (old_ids, type_) = match reg.by_id(app_id) {
        Some(entry) => (entry.resolved_runtime_ids.clone(), entry.type_),
        None => {
            send_reply(reply, req, ENOENT, 0, 0, &[]);
            return;
        }
    };
    if type_ != TYPE_APP {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    }
    for id in &ids {
        match reg.by_id(*id) {
            Some(entry) if entry.type_ == TYPE_RUNTIME => {}
            _ => {
                send_reply(reply, req, ENOENT, 0, 0, &[]);
                return;
            }
        }
    }
    for id in &old_ids {
        if let Some(runtime) = reg.by_id_mut(*id) {
            let was = runtime.dep_count;
            runtime.dep_count = runtime.dep_count.saturating_sub(1);
            if was > 0 && runtime.dep_count == 0 {
                runtime.flags |= FLAG_ORPHANED;
            }
        }
    }
    for id in &ids {
        if let Some(runtime) = reg.by_id_mut(*id) {
            runtime.dep_count = runtime.dep_count.saturating_add(1);
            runtime.flags &= !FLAG_ORPHANED;
        }
    }
    if let Some(entry) = reg.by_id_mut(app_id) {
        entry.resolved_runtime_ids.clear();
        entry.resolved_runtime_ids.extend_from_slice(&ids);
    }
    match persist(&mut reg) {
        Ok(()) => send_reply(reply, req, 0, 4, 0, &0i32.to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle_install_system(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    if !authorized(body.arg0 as u32) {
        send_reply(reply, req, bundle_core::errno::EPERM, 0, 0, &[]);
        return;
    }
    let Some(path) = fpm_path(body) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let mut reg = load_registry().unwrap_or_else(BundleRegistry::new);
    let trust = load_trust();
    let mut tx = TX.lock().unwrap();
    let mut p = |reg: &mut BundleRegistry| persist(reg);
    match tx::install_system(&StdFs, &mut reg, trust.as_ref(), &mut tx, path, &mut p) {
        Ok(id) => send_reply(reply, req, 0, 4, 0, &id.to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle_install_index(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    if !authorized(body.arg0 as u32) {
        send_reply(reply, req, bundle_core::errno::EPERM, 0, 0, &[]);
        return;
    }
    let Some(path) = fpm_path(body) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let mut reg = load_registry().unwrap_or_else(BundleRegistry::new);
    let trust = load_trust();
    let mut tx = TX.lock().unwrap();
    let mut p = |reg: &mut BundleRegistry| persist(reg);
    match tx::install_system_index(&StdFs, &mut reg, trust.as_ref(), &mut tx, path, &mut p) {
        Ok(count) => send_reply(reply, req, 0, 4, 0, &(count as u32).to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle_lease(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    let Some(body) = req_body(raw) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    let target = body.arg1 as u32;
    if body.arg0 == 0 {
        lease_revoke(target);
        send_reply(reply, req, 0, 4, 0, &0i32.to_le_bytes());
        return;
    }
    let Some(update_id) = fpm_path(body) else {
        send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
        return;
    };
    match lease_grant(target, update_id) {
        Ok(()) => send_reply(reply, req, 0, 4, 0, &0i32.to_le_bytes()),
        Err(e) => send_reply(reply, req, e, 0, 0, &[]),
    }
}

fn handle(reply: u32, req: &ipc::RecordHeader, raw: &[u8]) {
    match req.what {
        ipc::SVC_OP_BUNDLE_PING => send_reply(reply, req, 0, 0, 0, &[]),
        ipc::SVC_OP_BUNDLE_PREPARE => handle_prepare(reply, req, raw),
        ipc::SVC_OP_BUNDLE_COMMIT => handle_commit(reply, req, raw),
        ipc::SVC_OP_BUNDLE_UNINSTALL => handle_uninstall(reply, req, raw),
        ipc::SVC_OP_BUNDLE_SET_FLAGS => handle_set_flags(reply, req, raw),
        ipc::SVC_OP_BUNDLE_SET_ACTIVE => handle_set_active(reply, req, raw),
        ipc::SVC_OP_BUNDLE_SET_RUNTIME => handle_set_runtime(reply, req, raw),
        ipc::SVC_OP_BUNDLE_VERIFY => handle_verify(reply, req, raw),
        ipc::SVC_OP_BUNDLE_INSTALL_SYSTEM => handle_install_system(reply, req, raw),
        ipc::SVC_OP_BUNDLE_INSTALL_INDEX => handle_install_index(reply, req, raw),
        ipc::SVC_OP_BUNDLE_LEASE => handle_lease(reply, req, raw),
        ipc::SVC_OP_BUNDLE_REAP => handle_reap(raw),
        ipc::SVC_OP_BUNDLE_QUERY | ipc::SVC_OP_BUNDLE_LIST => {
            if raw.len() < size_of::<ipc::SvcNativeReq>() {
                send_reply(reply, req, bundle_core::errno::EINVAL, 0, 0, &[]);
                return;
            }
            let body = unsafe { &*(raw.as_ptr() as *const ipc::SvcNativeReq) };
            match req.what {
                ipc::SVC_OP_BUNDLE_QUERY => {
                    let Some(reg) = load_registry() else {
                        send_reply(reply, req, EIO, 0, 0, &[]);
                        return;
                    };
                    let id = body.arg0 as u32;
                    let key = key_bytes(&body.name);
                    let entry = if id != 0 {
                        reg.by_id(id)
                    } else {
                        core::str::from_utf8(key).ok().and_then(|k| reg.resolve(k))
                    };
                    match entry {
                        Some(entry) => {
                            let bytes = bundle_core::record::encode_record(entry);
                            reply_chunk(reply, req, &bytes, body.arg1 as u32);
                        }
                        None => send_reply(reply, req, ENOENT, 0, 0, &[]),
                    }
                }
                _ => {
                    let Some(reg) = load_registry() else {
                        send_reply(reply, req, EIO, 0, 0, &[]);
                        return;
                    };
                    let mut bytes = std::vec::Vec::new();
                    for entry in reg.iter() {
                        bytes.extend_from_slice(&bundle_core::record::encode_record(entry));
                    }
                    reply_chunk(reply, req, &bytes, body.arg0 as u32);
                }
            }
        }
        _ => send_reply(reply, req, ENOSYS, 0, 0, &[]),
    }
}

fn main() {
    let req = unsafe { api::port_create(0) };
    if req < 0 {
        println!("[fpmd] port_create failed: {}", req);
        return;
    }
    let ns = unsafe { api::ns_create(ipc::SVC_NS_FPM.as_ptr()) };
    if ns < 0 {
        println!("[fpmd] ns_create failed: {}", ns);
        return;
    }
    let r = unsafe { api::ns_register(ns, req) };
    if r < 0 {
        println!("[fpmd] ns_register failed: {}", r);
        return;
    }
    println!("[fpmd] ready (svc:fpm)");

    let mut buf = [0u8; 4096];
    let mut caps = [0u32; 4];
    loop {
        let n = unsafe {
            api::port_recv(
                req,
                buf.as_mut_ptr(),
                buf.len(),
                caps.as_mut_ptr(),
                caps.len(),
            )
        };
        if n <= 0 || caps[0] == 0 {
            continue;
        }
        let frame = &buf[..n as usize];
        if frame.len() < ipc::REC_HDR_SIZE {
            continue;
        }
        let hdr = unsafe { &*(frame.as_ptr() as *const ipc::RecordHeader) };
        if hdr.magic != ipc::REC_MAGIC {
            continue;
        }
        handle(caps[0], hdr, &frame[ipc::REC_HDR_SIZE..]);
        flush_reaps();
    }
}
