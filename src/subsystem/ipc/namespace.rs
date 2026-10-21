// ipc/namespace.rs — 服务发现命名空间
//
// Namespace 是名字 → PortSend 能力的全局映射表。
// 客户端调用 ns_lookup("audio") 拿到 PortSend fd，然后可以通过 port_send 发送请求。
//
// syscall：
//   336: ns_create(name_ptr) → fd (CapObject::Namespace(id))
//   337: ns_lookup(name_ptr) → fd wrapping PortSend, or -ENOENT
//   338: ns_register(ns_fd, port_send_fd) → 0 / errno

use crate::sync::SpinLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use abi::ipc as abi_ipc;

pub const NS_NAME_LEN: usize = 64;
/// 服务类别（0=通用；媒体/设备等类别由调用方约定）。
pub const NS_META_LEN: usize = 48;

pub struct NsService {
    pub name: [u8; NS_NAME_LEN],
    pub name_len: usize,
    pub port_id: u32,
    pub kind: u32,
    pub meta: [u8; NS_META_LEN],
    pub meta_len: usize,
}

pub struct NsEntry {
    pub id: u32,
    /// The legacy name creates the initial service in this namespace. New
    /// callers use ns_register_named and may publish any number of services.
    pub services: Vec<NsService>,
    pub refs: AtomicU32,
    pub used: bool,
}

impl NsEntry {
    const fn empty() -> Self {
        NsEntry {
            id: 0,
            services: Vec::new(),
            refs: AtomicU32::new(0),
            used: false,
        }
    }
}

const NS_SHARDS: usize = 8;
static NS_TABLES: [SpinLock<Vec<NsEntry>>; NS_SHARDS] = [
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
];

/// watch 观察者：登记/注销/信息变更时向 watch_port 投递记录载荷。
/// ns_filter = 0 表示关注全部命名空间。
struct NsWatcher {
    watch_port: u32,
    ns_filter: u32,
    used: bool,
}
static WATCHERS: SpinLock<alloc::vec::Vec<NsWatcher>> = SpinLock::new(alloc::vec::Vec::new());

// 单调递增的命名空间 id：slot 复用但 id 不复用，杜绝能力 id 的 ABA 复用问题。
static NEXT_NS_ID: AtomicU32 = AtomicU32::new(1);

fn alloc_ns_id() -> u32 {
    let id = NEXT_NS_ID.fetch_add(1, Ordering::Relaxed);
    // 极罕见的回绕到 0 的情况：再取一次，跳过 0。
    if id == 0 { NEXT_NS_ID.fetch_add(1, Ordering::Relaxed) } else { id }
}

#[inline]
fn ns_table(id: u32) -> &'static SpinLock<Vec<NsEntry>> {
    &NS_TABLES[(id as usize) % NS_SHARDS]
}

/// Allocate a namespace whose initial service name preserves the original ABI.
pub fn ns_create(name: &[u8]) -> Option<u32> {
    if name.is_empty() || name.len() > NS_NAME_LEN {
        return None;
    }
    // 重名拒绝(存量修复:单测 ns_create_rejects_duplicate_name 预期此
    // 行为,实现却缺失——测试与代码漂移,该测试必失败)。名字以首服务
    // 形式登记,重名检查覆盖所有已用表项的首服务名。
    {
        for table in NS_TABLES.iter() {
            let g = table.lock();
            if g.iter().any(|e| {
                e.used
                    && e.services
                        .first()
                        .map(|s| s.name_len == name.len() && &s.name[..name.len()] == name)
                        .unwrap_or(false)
            }) {
                return None;
            }
        }
    }
    let id = alloc_ns_id();
    let mut g = ns_table(id).lock();
    if let Some(idx) = g.iter().position(|e| !e.used) {
        let e = &mut g[idx];
        e.id = id;
        e.services.clear();
        e.services.push(NsService { name: copy_name(name)?, name_len: name.len(), port_id: 0, kind: 0, meta: [0; NS_META_LEN], meta_len: 0 });
        e.refs.store(1, Ordering::Relaxed);
        e.used = true;
        return Some(id);
    }
    g.try_reserve(1).ok()?;
    let mut e = NsEntry::empty();
    e.id = id;
    e.services.push(NsService { name: copy_name(name)?, name_len: name.len(), port_id: 0, kind: 0, meta: [0; NS_META_LEN], meta_len: 0 });
    e.refs.store(1, Ordering::Relaxed);
    e.used = true;
    g.push(e);
    Some(id)
}

/// Look up a published port by name. Returns the port_id or None.
pub fn ns_lookup(name: &[u8]) -> Option<u32> {
    for table in &NS_TABLES {
        let g = table.lock();
        if let Some(port) = g.iter().filter(|e| e.used).flat_map(|e| e.services.iter())
            .find(|s| s.port_id != 0 && s.name_len == name.len() && s.name[..s.name_len] == *name)
            .map(|s| s.port_id) { return Some(port); }
    }
    None
}

/// Register a port_id under namespace id.
pub fn ns_register(ns_id: u32, port_id: u32) -> bool {
    let event = {
        let mut g = ns_table(ns_id).lock();
        if let Some(e) = g.iter_mut().find(|e| e.used && e.id == ns_id) {
            if let Some(service) = e.services.first_mut() {
                service.port_id = port_id;
                Some((e.id, service.kind, service.name, service.name_len, service.meta_len))
            } else { return false; }
        } else {
            return false;
        }
    };
    if let Some((nsid, kind, name, name_len, meta_len)) = event {
        notify(abi_ipc::NS_EV_REGISTER, nsid, kind, &name[..name_len], meta_len);
    }
    true
}

pub fn ns_register_named(ns_id: u32, name: &[u8], port_id: u32) -> bool {
    if name.is_empty() || name.len() > NS_NAME_LEN { return false; }
    // 仅在新建或 port 变更时通知（幂等重发布不产生 watch 事件）。
    let event = {
        let mut g = ns_table(ns_id).lock();
        let Some(ns) = g.iter_mut().find(|e| e.used && e.id == ns_id) else { return false; };
        if let Some(service) = ns.services.iter_mut().find(|s| s.name_len == name.len() && s.name[..s.name_len] == *name) {
            if service.port_id == port_id {
                None
            } else {
                service.port_id = port_id;
                Some((ns.id, service.kind, service.name, service.name_len, service.meta_len))
            }
        } else {
            let Some(copied) = copy_name(name) else { return false; };
            if ns.services.try_reserve(1).is_err() { return false; }
            ns.services.push(NsService { name: copied, name_len: name.len(), port_id, kind: 0, meta: [0; NS_META_LEN], meta_len: 0 });
            Some((ns.id, 0u32, copied, name.len(), 0usize))
        }
    };
    if let Some((nsid, kind, nm, name_len, meta_len)) = event {
        notify(abi_ipc::NS_EV_REGISTER, nsid, kind, &nm[..name_len.min(NS_NAME_LEN)], meta_len);
    }
    true
}

pub fn ns_lookup_in(ns_id: u32, name: &[u8]) -> Option<u32> {
    let g = ns_table(ns_id).lock();
    g.iter().find(|e| e.used && e.id == ns_id)?.services.iter()
        .find(|s| s.port_id != 0 && s.name_len == name.len() && s.name[..s.name_len] == *name)
        .map(|s| s.port_id)
}

fn copy_name(name: &[u8]) -> Option<[u8; NS_NAME_LEN]> {
    if name.is_empty() || name.len() > NS_NAME_LEN { return None; }
    let mut out = [0u8; NS_NAME_LEN]; out[..name.len()].copy_from_slice(name); Some(out)
}

pub fn ns_addref(id: u32) {
    let g = ns_table(id).lock();
    if let Some(ns) = g.iter().find(|e| e.used && e.id == id) { ns.refs.fetch_add(1, Ordering::Relaxed); }
}

pub fn ns_close(ns_id: u32) {
    let mut g = ns_table(ns_id).lock();
    if let Some(e) = g.iter_mut().find(|e| e.used && e.id == ns_id) {
        if e.refs.fetch_sub(1, Ordering::Relaxed) == 1 { e.services.clear(); e.used = false; }
    }
}

/// Unregister the port published under a namespace (without closing the ns slot).
pub fn ns_unregister(ns_id: u32) {
    let events = {
        let mut g = ns_table(ns_id).lock();
        let mut ev = alloc::vec::Vec::new();
        if let Some(e) = g.iter_mut().find(|e| e.used && e.id == ns_id) {
            for service in &mut e.services {
                if service.port_id != 0 {
                    ev.push((e.id, service.kind, service.name, service.name_len, service.meta_len));
                }
                service.port_id = 0;
            }
        }
        ev
    };
    for (nsid, kind, name, name_len, meta_len) in events {
        notify(abi_ipc::NS_EV_UNREGISTER, nsid, kind, &name[..name_len.min(NS_NAME_LEN)], meta_len);
    }
}

/// Unregister a service by name (sets port_id to 0 for the matching entry).
pub fn ns_unregister_by_name(name: &[u8]) {
    let mut events = alloc::vec::Vec::new();
    for table in &NS_TABLES {
        let mut g = table.lock();
        for e in g.iter_mut().filter(|e| e.used) {
            for service in e.services.iter_mut().filter(|s| s.name_len == name.len() && s.name[..s.name_len] == *name) {
                if service.port_id != 0 {
                    events.push((e.id, service.kind, service.name, service.name_len, service.meta_len));
                }
                service.port_id = 0;
            }
        }
    }
    for (nsid, kind, nm, name_len, meta_len) in events {
        notify(abi_ipc::NS_EV_UNREGISTER, nsid, kind, &nm[..name_len.min(NS_NAME_LEN)], meta_len);
    }
}

// -----------------------------------------------------------------------
// watch（Phase C：统一注册与通知）
// -----------------------------------------------------------------------

/// 登记 watch 端口（PortRecv port id）。ns_filter=0 关注全部。
/// 返回 watcher 序号；port 关闭后投递自然失败（EBADF 被忽略并清除观察者）。
pub fn ns_watch(watch_port: u32, ns_filter: u32) -> bool {
    if watch_port == 0 { return false; }
    let mut g = WATCHERS.lock();
    if let Some(w) = g.iter_mut().find(|w| !w.used) {
        w.watch_port = watch_port;
        w.ns_filter = ns_filter;
        w.used = true;
        return true;
    }
    if g.try_reserve(1).is_err() { return false; }
    g.push(NsWatcher { watch_port, ns_filter, used: true });
    true
}

/// 设置服务条目的类别与元数据（触发 NS_EV_SET_INFO）。
pub fn ns_set_info(ns_id: u32, name: &[u8], kind: u32, meta: &[u8]) -> bool {
    if name.is_empty() || name.len() > NS_NAME_LEN || meta.len() > NS_META_LEN { return false; }
    let event = {
        let mut g = ns_table(ns_id).lock();
        let Some(ns) = g.iter_mut().find(|e| e.used && e.id == ns_id) else { return false; };
        let Some(service) = ns.services.iter_mut().find(|s| s.name_len == name.len() && s.name[..s.name_len] == *name) else { return false; };
        service.kind = kind;
        service.meta[..meta.len()].copy_from_slice(meta);
        service.meta_len = meta.len();
        (ns.id, service.name, service.name_len, meta.len())
    };
    let (nsid, nm, name_len, meta_len) = event;
    notify(abi_ipc::NS_EV_SET_INFO, nsid, kind, &nm[..name_len.min(NS_NAME_LEN)], meta_len);
    true
}

/// 向所有匹配的 watch 端口投递事件记录（RecordHeader + NS_EVENT_SIZE 载荷）。
/// watch 端口已失效（无接收端）时清除该观察者。
fn notify(event: u32, ns_id: u32, kind: u32, name: &[u8], meta_len: usize) {
    let mut payload = [0u8; abi_ipc::REC_HDR_SIZE + abi_ipc::NS_EVENT_SIZE];
    let hdr = abi_ipc::RecordHeader {
        magic: abi_ipc::REC_MAGIC,
        flags: 0,
        what: event,
        _pad: 0,
        correlation: ns_id as u64,
        reply_to: 0,
        reserved: 0,
    };
    // RecordHeader 是 repr(C) POD：按字节视图拷入载荷（内核/用户态同布局）。
    let hdr_bytes = unsafe {
        core::slice::from_raw_parts(
            &hdr as *const abi_ipc::RecordHeader as *const u8,
            core::mem::size_of::<abi_ipc::RecordHeader>(),
        )
    };
    payload[..abi_ipc::REC_HDR_SIZE].copy_from_slice(hdr_bytes);
    let d = &mut payload[abi_ipc::REC_HDR_SIZE..];
    d[abi_ipc::NS_EV_EVENT..abi_ipc::NS_EV_EVENT + 4].copy_from_slice(&event.to_le_bytes());
    d[abi_ipc::NS_EV_NS_ID..abi_ipc::NS_EV_NS_ID + 4].copy_from_slice(&ns_id.to_le_bytes());
    d[abi_ipc::NS_EV_KIND..abi_ipc::NS_EV_KIND + 4].copy_from_slice(&kind.to_le_bytes());
    let n = name.len().min(NS_NAME_LEN);
    d[abi_ipc::NS_EV_NAME..abi_ipc::NS_EV_NAME + n].copy_from_slice(&name[..n]);
    d[abi_ipc::NS_EV_META_LEN..abi_ipc::NS_EV_META_LEN + 4].copy_from_slice(&(meta_len as u32).to_le_bytes());

    let mut stale = alloc::vec::Vec::new();
    {
        let mut g = WATCHERS.lock();
        for w in g.iter_mut().filter(|w| w.used && (w.ns_filter == 0 || w.ns_filter == ns_id)) {
            let msg = crate::ipc::port::PortMessage {
                msg_type: crate::ipc::port::msg_type::DATA,
                data: payload.to_vec(),
                caps: alloc::vec![],
            band: 0,
        };
            if crate::ipc::port::port_enqueue(w.watch_port, msg).is_err() {
                stale.push(w.watch_port);
                w.used = false;
            }
        }
    }
    let _ = stale;
}

/// DSM 驱动事件桥（Phase C）：驱动注册/注销/状态变更以 watch 记录广播。
/// ns_id 恒为 0（DSM 源事件无 namespace 条目；watcher 以 what 区分来源）。
pub fn ns_notify_driver(event: u32, kind: u32, name: &[u8]) {
    let mut nm = [0u8; NS_NAME_LEN];
    let n = name.len().min(NS_NAME_LEN);
    nm[..n].copy_from_slice(&name[..n]);
    notify(event, 0, kind, &nm[..n], 0);
}

/// procfs roster：全部活跃服务条目 (name, kind, meta_len, port_id)。
pub fn ns_roster() -> alloc::vec::Vec<([u8; NS_NAME_LEN], u32, usize, u32)> {
    let mut out = alloc::vec::Vec::new();
    for table in &NS_TABLES {
        let g = table.lock();
        for s in g.iter().filter(|e| e.used).flat_map(|e| e.services.iter()) {
            if s.port_id == 0 { continue; }
            let mut name = [0u8; NS_NAME_LEN];
            name[..s.name_len].copy_from_slice(&s.name[..s.name_len]);
            out.push((name, s.kind, s.meta_len, s.port_id));
        }
    }
    out
}

/// List up to `max` namespace names. Each entry is exactly NS_NAME_LEN bytes,
/// zero-padded. Only entries with a registered port_id are returned.
pub fn ns_list(max: usize) -> alloc::vec::Vec<[u8; NS_NAME_LEN]> {
    let mut out = alloc::vec::Vec::new();
    for table in &NS_TABLES {
        let g = table.lock();
        for service in g.iter().filter(|e| e.used).flat_map(|e| e.services.iter().filter(|s| s.port_id != 0)) {
            if out.len() == max { return out; }
            let mut name = [0u8; NS_NAME_LEN];
            name[..service.name_len].copy_from_slice(&service.name[..service.name_len]);
            out.push(name);
        }
    }
    out
}

/// Phase Q：列出服务条目（含 kind/port/meta），128B/条（NS_LEX_* 布局）。
pub fn ns_list_ex(max: usize) -> alloc::vec::Vec<[u8; 128]> {
    let mut out = alloc::vec::Vec::new();
    for table in &NS_TABLES {
        let g = table.lock();
        for service in g.iter().filter(|e| e.used).flat_map(|e| e.services.iter().filter(|s| s.port_id != 0)) {
            if out.len() == max { return out; }
            let mut e = [0u8; 128];
            e[abi_ipc::NS_LEX_NAME..abi_ipc::NS_LEX_NAME + NS_NAME_LEN].copy_from_slice(&service.name);
            e[abi_ipc::NS_LEX_KIND..abi_ipc::NS_LEX_KIND + 4].copy_from_slice(&service.kind.to_le_bytes());
            e[abi_ipc::NS_LEX_PORT..abi_ipc::NS_LEX_PORT + 4].copy_from_slice(&service.port_id.to_le_bytes());
            e[abi_ipc::NS_LEX_META_LEN..abi_ipc::NS_LEX_META_LEN + 4].copy_from_slice(&(service.meta_len as u32).to_le_bytes());
            e[abi_ipc::NS_LEX_META..abi_ipc::NS_LEX_META + NS_META_LEN].copy_from_slice(&service.meta);
            out.push(e);
        }
    }
    out
}

pub fn init() {
    for table in &NS_TABLES { table.lock().clear(); }
}

// -----------------------------------------------------------------------
// 单元回归测试
// -----------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn reset() { for table in &NS_TABLES { table.lock().clear(); } }

    #[test]
    fn ns_create_and_lookup_before_register() {
        reset();
        let id = ns_create(b"audio").unwrap();
        assert!(id > 0);
        // Not yet registered — lookup should return None.
        assert!(ns_lookup(b"audio").is_none());
    }

    #[test]
    fn ns_create_rejects_duplicate_name() {
        reset();
        let a = ns_create(b"audio").unwrap();
        assert!(ns_create(b"audio").is_none());
        let _ = a;
    }

    #[test]
    fn ns_register_enables_lookup() {
        reset();
        let id = ns_create(b"video").unwrap();
        ns_register(id, 42);
        assert_eq!(ns_lookup(b"video"), Some(42));
    }

    #[test]
    fn ns_unregister_hides_entry() {
        reset();
        let id = ns_create(b"midi").unwrap();
        ns_register(id, 7);
        assert!(ns_lookup(b"midi").is_some());
        ns_unregister(id);
        assert!(ns_lookup(b"midi").is_none());
    }

    #[test]
    fn ns_list_returns_registered_only() {
        reset();
        let a = ns_create(b"svc_a").unwrap();
        let b = ns_create(b"svc_b").unwrap();
        ns_register(a, 1);
        // b is not registered
        let list = ns_list(16);
        assert_eq!(list.len(), 1);
        assert_eq!(&list[0][..5], b"svc_a");
        let _ = b;
    }

    #[test]
    fn ns_close_removes_slot() {
        reset();
        let id = ns_create(b"tmp").unwrap();
        ns_register(id, 99);
        ns_close(id);
        assert!(ns_lookup(b"tmp").is_none());
    }

    #[test]
    fn ns_name_too_long_rejected() {
        reset();
        let long = [b'x'; NS_NAME_LEN + 1];
        assert!(ns_create(&long).is_none());
    }
}
