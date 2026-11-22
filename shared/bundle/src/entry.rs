// kernel/src/fpm/entry.rs — 内核 BundleRegistry 数据结构（no_std + alloc）
//
// 字段对齐 fpm-registry.md「内核注册表」。第一阶段实现完整持久化与查询；
// PermissionPolicy 仅保存与编解码，不做强制（强制属于第二阶段凭证模型）。
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Bundle 类型：0=app，1=runtime。
pub const TYPE_APP: u8 = 0;
pub const TYPE_RUNTIME: u8 = 1;

/// 实例来源：0=preinstalled，1=local，2=remote。
pub const SOURCE_PREINSTALLED: u8 = 0;
pub const SOURCE_LOCAL: u8 = 1;
pub const SOURCE_REMOTE: u8 = 2;

// flags 位（与用户态 registry::flags 对齐）。
pub const FLAG_ENABLED: u32 = 1 << 0;
// bit 1（自启动）由 packages/fpm/core 定义（唯一 owner）；内核只按 u32 透传，
// 不再重复声明，避免"同一标志两个来源"。
pub const FLAG_PENDING_UNINSTALL: u32 = 1 << 2;
pub const FLAG_SYSTEM: u32 = 1 << 3;
pub const FLAG_ORPHANED: u32 = 1 << 4;

/// 名称字段固定容量：最长 63 字节 UTF-8 + NUL 终止。
pub const NAME_LEN: usize = 64;

#[derive(Clone)]
pub struct BundleIntegrity {
    /// 排除 integrity/signature 后的规范化 manifest SHA-256。
    pub manifest_hash: [u8; 32],
    /// files 清单（相对路径 → SHA-256），与 manifest.checksums 一致。
    pub files: Vec<(String, [u8; 32])>,
}

/// 权限策略：第一阶段只保存能力位图与规则原始字节，不做强制。
#[derive(Clone)]
pub struct PermissionPolicy {
    /// 非路径能力位图（display/network/process 等）。
    pub capabilities: u64,
    /// 编码后的路径/设备/网络/进程/IPC 规则（显式帧，第二阶段解析强制）。
    pub raw_rules: Vec<u8>,
    /// true：bundle 策略，未命中规则即拒绝；false：传统程序基线，保持宽松。
    pub default_deny: bool,
}

#[derive(Clone)]
pub struct BundleCommand {
    pub name: [u8; NAME_LEN],
    // 注：name 以 NUL 结尾，比较时用 name_trimmed()。
    /// 规范绝对路径，exec 按此匹配。
    pub entry_path: String,
    /// 可选 ino 强化定位（当前 ABI 不暴露 ino，恒为 None）。
    pub entry_object_id: Option<u64>,
    pub entry_parent: Option<u64>,
    /// None 时继承 BundleEntry.policy。
    pub policy: Option<Arc<PermissionPolicy>>,
}

impl BundleCommand {
    pub fn name_trimmed(&self) -> &[u8] {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(self.name.len());
        &self.name[..n]
    }
}

#[derive(Clone)]
pub struct BundleEntry {
    /// 不可复用的实例 ID（注册时分配）。
    pub id: u32,
    /// 0=app，1=runtime。
    pub type_: u8,
    /// 名称，最长 63 字节，末字节 NUL。
    pub name: [u8; NAME_LEN],
    /// 规范反向域名标识符，最大 255 字节。
    pub bundle_id: String,
    /// 语义版本三元组。
    pub version_major: u16,
    pub version_minor: u16,
    pub version_patch: u16,
    /// 规范绝对路径，最大 4096 字节。
    pub path: String,
    pub commands: Vec<BundleCommand>,
    pub policy: Arc<PermissionPolicy>,
    pub flags: u32,
    /// receipt：实际绑定的 runtime 实例 ID。
    pub resolved_runtime_ids: Vec<u32>,
    /// 依赖此 runtime 实例的 bundle 数。
    pub dep_count: u32,
    /// 当前绑定此实例的进程数（fork/exec/exit 维护，reaper 据此收尾卸载）。
    pub process_refcount: u32,
    /// 0=preinstalled,1=local,2=remote。
    pub source_type: u8,
    /// 需要的内核 ABI 版本。
    pub min_kernel_abi: u16,
    /// 安装时冻结的完整性 receipt。
    pub integrity: BundleIntegrity,
}

impl BundleEntry {
    pub fn enabled(&self) -> bool {
        self.flags & FLAG_ENABLED != 0
    }
    pub fn is_system(&self) -> bool {
        self.flags & FLAG_SYSTEM != 0
    }
    pub fn is_pending_uninstall(&self) -> bool {
        self.flags & FLAG_PENDING_UNINSTALL != 0
    }
    pub fn version_tuple(&self) -> (u16, u16, u16) {
        (self.version_major, self.version_minor, self.version_patch)
    }

    /// 拷贝名称为字节切片（去掉 NUL 之后的尾部）。
    pub fn name_trimmed(&self) -> &[u8] {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(self.name.len());
        &self.name[..n]
    }
}

/// `MAJOR.MINOR.PATCH` → 三元组；格式非法返回 None。
fn parse_version_triplet(value: &str) -> Option<(u16, u16, u16)> {
    let mut parts = value.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// 内核注册表：entries 以槽位存储，id 单调不复用。
pub struct BundleRegistry {
    pub entries: Vec<Option<BundleEntry>>,
    pub count: usize,
    /// 下一个可分配实例 ID。
    pub next_id: u32,
    /// 持久化序列号（单调，每次提交递增）。
    pub sequence: u64,
    /// active 映射：bundle_id → 实例 ID（仅 app；runtime 不持有 active）。
    pub active: Vec<(String, u32)>,
    /// 每个 package signing key 已接受的最大 epoch（单调水位，随注册表持久化）。
    pub accepted_epochs: Vec<(String, u64)>,
}

impl Default for BundleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BundleRegistry {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            count: 0,
            next_id: 1,
            sequence: 0,
            active: Vec::new(),
            accepted_epochs: Vec::new(),
        }
    }

    /// active 映射查询。
    pub fn active_id(&self, bundle_id: &str) -> Option<u32> {
        self.active
            .iter()
            .find(|(key, _)| key == bundle_id)
            .map(|(_, id)| *id)
    }

    /// 原子写 active 映射（同 bundle_id 仅保留一项）。
    pub fn set_active(&mut self, bundle_id: &str, id: u32) {
        if let Some(slot) = self.active.iter_mut().find(|(key, _)| key == bundle_id) {
            slot.1 = id;
        } else {
            self.active.push((String::from(bundle_id), id));
        }
    }

    /// 删除指向该实例的 active 映射（回退解析接管，直到下次提交覆盖）。
    pub fn clear_active_if(&mut self, id: u32) {
        self.active.retain(|(_, active_id)| *active_id != id);
    }

    /// 已接受的 key epoch 水位。
    pub fn accepted_epoch(&self, key_id: &str) -> Option<u64> {
        self.accepted_epochs
            .iter()
            .find(|(key, _)| key == key_id)
            .map(|(_, epoch)| *epoch)
    }

    /// 单调推进 key epoch 水位（不降级）。
    pub fn note_epoch(&mut self, key_id: &str, epoch: u64) {
        if let Some(slot) = self.accepted_epochs.iter_mut().find(|(key, _)| key == key_id) {
            slot.1 = slot.1.max(epoch);
        } else {
            self.accepted_epochs.push((String::from(key_id), epoch));
        }
    }

    /// 修改标志位。`mask` 选位，`value` 提供新值。
    pub fn set_flags(&mut self, id: u32, mask: u32, value: u32) -> bool {
        match self.by_id_mut(id) {
            Some(entry) => {
                entry.flags = (entry.flags & !mask) | (value & mask);
                true
            }
            None => false,
        }
    }

    /// 确保槽位容量足以容纳 id。
    pub(crate) fn ensure_slot(&mut self, id: u32) {
        let need = id as usize;
        if self.entries.len() < need {
            self.entries.resize_with(need, || None);
        }
    }

    pub fn by_id(&self, id: u32) -> Option<&BundleEntry> {
        self.entries
            .get(id as usize - 1)
            .and_then(|slot| slot.as_ref())
    }

    pub fn by_id_mut(&mut self, id: u32) -> Option<&mut BundleEntry> {
        self.entries
            .get_mut(id as usize - 1)
            .and_then(|slot| slot.as_mut())
    }

    pub fn iter(&self) -> impl Iterator<Item = &BundleEntry> + '_ {
        self.entries.iter().filter_map(|slot| slot.as_ref())
    }

    pub fn by_bundle_id<'a>(&'a self, bundle_id: &str) -> Vec<&'a BundleEntry> {
        self.iter()
            .filter(|e| e.bundle_id == bundle_id)
            .collect()
    }

    pub fn by_name<'a>(&'a self, name: &[u8]) -> Vec<&'a BundleEntry> {
        self.iter()
            .filter(|e| e.name_trimmed() == name)
            .collect()
    }

    /// ABI 门：bundle 的 `min_kernel_abi` 必须落在兼容窗口内。
    pub fn abi_compatible(entry: &BundleEntry) -> bool {
        entry.min_kernel_abi <= abi::KERNEL_ABI_VERSION
            && entry.min_kernel_abi >= abi::KERNEL_ABI_MIN_COMPAT
    }

    /// 名称/bundle_id/bundle_id@version 解析。
    /// 裁决顺序：active 显式映射 > ABI 门 > 版本最高 > 实例 ID 最小。
    pub fn resolve(&self, key: &str) -> Option<&BundleEntry> {
        // bundle_id@version 精确锁定。
        if let Some((bundle_id, version)) = key.split_once('@') {
            let want = parse_version_triplet(version);
            return self
                .iter()
                .filter(|e| {
                    e.bundle_id == bundle_id && want.is_some_and(|v| e.version_tuple() == v)
                })
                .min_by_key(|e| e.id);
        }
        // active 显式映射优先（仅 app）。
        if let Some(active_id) = self.active_id(key) {
            if let Some(entry) = self.by_id(active_id) {
                if Self::abi_compatible(entry) {
                    return Some(entry);
                }
            }
        }
        let mut candidates = self.by_bundle_id(key);
        if candidates.is_empty() {
            candidates = self.by_name(key.as_bytes());
        }
        if candidates.is_empty() {
            // 命令 alias：返回所属 bundle。
            if let Some(entry) = self.iter().find(|entry| {
                entry
                    .commands
                    .iter()
                    .any(|command| command.name_trimmed() == key.as_bytes())
            }) {
                if Self::abi_compatible(entry) {
                    return Some(entry);
                }
            }
        }
        candidates
            .into_iter()
            .filter(|e| Self::abi_compatible(e))
            .min_by_key(|e| (core::cmp::Reverse(e.version_tuple()), e.id))
    }

    /// 分配新实例 id 并插入条目；app 同时写入 active 映射。
    pub fn insert(&mut self, mut entry: BundleEntry) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        entry.id = id;
        let bundle_id = entry.bundle_id.clone();
        let is_app = entry.type_ == TYPE_APP;
        self.ensure_slot(id);
        self.entries[id as usize - 1] = Some(entry);
        self.count += 1;
        if is_app {
            self.set_active(&bundle_id, id);
        }
        id
    }

    /// 删除条目（不做文件删除），并清理指向它的 active 映射。
    pub fn remove(&mut self, id: u32) -> bool {
        if let Some(slot) = self.entries.get_mut(id as usize - 1) {
            if slot.is_some() {
                *slot = None;
                self.count -= 1;
                self.clear_active_if(id);
                return true;
            }
        }
        false
    }
}
