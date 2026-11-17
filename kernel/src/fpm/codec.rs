// kernel/src/fpm/codec.rs — registry 固定帧二进制编解码（FPMR）
//
// 帧布局（小端）：
//   magic[4] "FPMR" | schema_version u16 | sequence u64 | payload_len u32
//   | payload[payload_len] | sha256[32]（覆盖 magic 起至 payload 末尾）
//
// payload 是显式编码的 RegistryRecord（不是内存镜像）。所有变长字段以 u32
// 长度前缀；Reader 全程边界检查，任何越界/魔术/哈希/版本不符即整体失败。
use crate::fpm::entry::*;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 4] = b"FPMR";
/// v2：条目增加 process_refcount；payload 尾部增加 active 映射与 key epoch 水位。
pub const SCHEMA_VERSION: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    Truncated,
    BadMagic,
    UnsupportedSchema,
    LengthMismatch,
    BadChecksum,
    BadValue,
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn fixed(&mut self, v: &[u8]) {
        self.buf.extend_from_slice(v);
    }
    fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.buf.extend_from_slice(v);
    }
}

struct Reader<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        let end = self.pos.checked_add(n).ok_or(CodecError::Truncated)?;
        if end > self.src.len() {
            return Err(CodecError::Truncated);
        }
        let out = &self.src[self.pos..end];
        self.pos = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, CodecError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, CodecError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, CodecError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn fixed(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        self.take(n)
    }
    fn bytes(&mut self) -> Result<&'a [u8], CodecError> {
        let n = self.u32()? as usize;
        self.take(n)
    }
}

fn encode_policy(w: &mut Writer, p: &PermissionPolicy) {
    w.u64(p.capabilities);
    w.bytes(&p.raw_rules);
    w.u8(if p.default_deny { 1 } else { 0 });
}

fn decode_policy(r: &mut Reader) -> Result<PermissionPolicy, CodecError> {
    let capabilities = r.u64()?;
    let raw_rules = r.bytes()?.to_vec();
    let default_deny = r.u8()? != 0;
    Ok(PermissionPolicy {
        capabilities,
        raw_rules,
        default_deny,
    })
}

fn encode_command(w: &mut Writer, c: &BundleCommand) {
    w.fixed(&c.name);
    w.bytes(c.entry_path.as_bytes());
    match c.entry_object_id {
        Some(v) => {
            w.u8(1);
            w.u64(v);
        }
        None => w.u8(0),
    }
    match c.entry_parent {
        Some(v) => {
            w.u8(1);
            w.u64(v);
        }
        None => w.u8(0),
    }
    match &c.policy {
        Some(p) => {
            w.u8(1);
            encode_policy(w, p);
        }
        None => w.u8(0),
    }
}

fn decode_command(r: &mut Reader) -> Result<BundleCommand, CodecError> {
    let mut name = [0u8; NAME_LEN];
    name.copy_from_slice(r.fixed(NAME_LEN)?);
    let entry_path = String::from_utf8(r.bytes()?.to_vec()).map_err(|_| CodecError::BadValue)?;
    let entry_object_id = if r.u8()? != 0 {
        Some(r.u64()?)
    } else {
        None
    };
    let entry_parent = if r.u8()? != 0 {
        Some(r.u64()?)
    } else {
        None
    };
    let policy = if r.u8()? != 0 {
        Some(Arc::new(decode_policy(r)?))
    } else {
        None
    };
    Ok(BundleCommand {
        name,
        entry_path,
        entry_object_id,
        entry_parent,
        policy,
    })
}

fn encode_entry(w: &mut Writer, e: &BundleEntry) {
    w.u32(e.id);
    w.u8(e.type_);
    w.fixed(&e.name);
    w.bytes(e.bundle_id.as_bytes());
    w.u16(e.version_major);
    w.u16(e.version_minor);
    w.u16(e.version_patch);
    w.bytes(e.path.as_bytes());
    w.u32(e.flags);
    w.u32(e.dep_count);
    w.u32(e.process_refcount);
    w.u8(e.source_type);
    w.u16(e.min_kernel_abi);
    encode_policy(w, &e.policy);
    w.fixed(&e.integrity.manifest_hash);
    w.u32(e.integrity.files.len() as u32);
    for (path, hash) in &e.integrity.files {
        w.bytes(path.as_bytes());
        w.fixed(hash);
    }
    w.u32(e.resolved_runtime_ids.len() as u32);
    for rid in &e.resolved_runtime_ids {
        w.u32(*rid);
    }
    w.u32(e.commands.len() as u32);
    for c in &e.commands {
        encode_command(w, c);
    }
}

fn decode_entry(r: &mut Reader) -> Result<BundleEntry, CodecError> {
    let id = r.u32()?;
    let type_ = r.u8()?;
    let mut name = [0u8; NAME_LEN];
    name.copy_from_slice(r.fixed(NAME_LEN)?);
    let bundle_id = String::from_utf8(r.bytes()?.to_vec()).map_err(|_| CodecError::BadValue)?;
    let version_major = r.u16()?;
    let version_minor = r.u16()?;
    let version_patch = r.u16()?;
    let path = String::from_utf8(r.bytes()?.to_vec()).map_err(|_| CodecError::BadValue)?;
    let flags = r.u32()?;
    let dep_count = r.u32()?;
    let process_refcount = r.u32()?;
    let source_type = r.u8()?;
    let min_kernel_abi = r.u16()?;
    let policy = Arc::new(decode_policy(r)?);
    let mut manifest_hash = [0u8; 32];
    manifest_hash.copy_from_slice(r.fixed(32)?);
    let file_count = r.u32()?;
    let mut files = Vec::new();
    for _ in 0..file_count {
        let p = String::from_utf8(r.bytes()?.to_vec()).map_err(|_| CodecError::BadValue)?;
        let mut h = [0u8; 32];
        h.copy_from_slice(r.fixed(32)?);
        files.push((p, h));
    }
    let rt_count = r.u32()?;
    let mut resolved_runtime_ids = Vec::new();
    for _ in 0..rt_count {
        resolved_runtime_ids.push(r.u32()?);
    }
    let cmd_count = r.u32()?;
    let mut commands = Vec::new();
    for _ in 0..cmd_count {
        commands.push(decode_command(r)?);
    }
    let _ = id;
    Ok(BundleEntry {
        id,
        type_,
        name,
        bundle_id,
        version_major,
        version_minor,
        version_patch,
        path,
        commands,
        policy,
        flags,
        resolved_runtime_ids,
        dep_count,
        process_refcount,
        source_type,
        min_kernel_abi,
        integrity: BundleIntegrity {
            manifest_hash,
            files,
        },
    })
}

/// 编码整个注册表为完整 FPMR 帧（含帧头与尾部 SHA-256）。
pub fn encode_registry(reg: &BundleRegistry) -> Vec<u8> {
    let mut w = Writer::new();
    w.fixed(MAGIC);
    w.u16(SCHEMA_VERSION);
    w.u64(reg.sequence);
    // payload 单独构建以便写 payload_len。
    let mut p = Writer::new();
    p.u32(reg.next_id);
    p.u32(reg.count as u32);
    p.u32(reg.entries.iter().filter(|s| s.is_some()).count() as u32);
    for slot in &reg.entries {
        if let Some(e) = slot {
            encode_entry(&mut p, e);
        }
    }
    p.u32(reg.active.len() as u32);
    for (bundle_id, id) in &reg.active {
        p.bytes(bundle_id.as_bytes());
        p.u32(*id);
    }
    p.u32(reg.accepted_epochs.len() as u32);
    for (key_id, epoch) in &reg.accepted_epochs {
        p.bytes(key_id.as_bytes());
        p.u64(*epoch);
    }
    w.u32(p.buf.len() as u32);
    let header_and_payload_len = w.buf.len() + p.buf.len();
    w.fixed(&p.buf);
    let mut hasher = Sha256::new();
    hasher.update(&w.buf);
    let digest = hasher.finalize();
    w.fixed(&digest);
    debug_assert_eq!(w.buf.len(), header_and_payload_len + 32);
    w.buf
}

/// 校验并解码 FPMR 帧，重建注册表。
pub fn decode_registry(src: &[u8]) -> Result<BundleRegistry, CodecError> {
    if src.len() < 4 + 2 + 8 + 4 + 32 {
        return Err(CodecError::Truncated);
    }
    let mut r = Reader::new(src);
    if r.fixed(4)? != MAGIC {
        return Err(CodecError::BadMagic);
    }
    let schema = r.u16()?;
    if schema != SCHEMA_VERSION {
        return Err(CodecError::UnsupportedSchema);
    }
    let sequence = r.u64()?;
    let payload_len = r.u32()? as usize;
    // 哈希覆盖：从开头到 payload 末尾。
    let payload_end = 4 + 2 + 8 + 4 + payload_len;
    if payload_end + 32 != src.len() {
        return Err(CodecError::LengthMismatch);
    }
    // 先跳过 payload，再读尾部 32 字节哈希（r 当前位于 payload 起点）。
    r.take(payload_len)?;
    let mut have = [0u8; 32];
    have.copy_from_slice(r.fixed(32)?);
    let mut hasher = Sha256::new();
    hasher.update(&src[..payload_end]);
    let want = hasher.finalize();
    if have != want[..] {
        return Err(CodecError::BadChecksum);
    }
    // 解码 payload。
    let mut pr = Reader::new(&src[4 + 2 + 8 + 4..payload_end]);
    let next_id = pr.u32()?;
    let count = pr.u32()?;
    let entry_count = pr.u32()?;
    let mut reg = BundleRegistry::new();
    let mut max_id = 0u32;
    for _ in 0..entry_count {
        let e = decode_entry(&mut pr)?;
        let eid = e.id;
        max_id = max_id.max(eid);
        reg.ensure_slot(eid);
        reg.entries[eid as usize - 1] = Some(e);
    }
    let active_count = pr.u32()?;
    for _ in 0..active_count {
        let bundle_id =
            String::from_utf8(pr.bytes()?.to_vec()).map_err(|_| CodecError::BadValue)?;
        let id = pr.u32()?;
        if reg.by_id(id).is_none() {
            return Err(CodecError::BadValue);
        }
        reg.active.push((bundle_id, id));
    }
    let epoch_count = pr.u32()?;
    for _ in 0..epoch_count {
        let key_id = String::from_utf8(pr.bytes()?.to_vec()).map_err(|_| CodecError::BadValue)?;
        let epoch = pr.u64()?;
        reg.accepted_epochs.push((key_id, epoch));
    }
    if pr.pos != payload_len {
        return Err(CodecError::LengthMismatch);
    }
    reg.count = count as usize;
    reg.next_id = next_id;
    reg.sequence = sequence;
    if reg.count != entry_count as usize || max_id >= next_id {
        return Err(CodecError::BadValue);
    }
    Ok(reg)
}
