// shared/bundle/src/record.rs — 内核 ↔ 用户态 Bundle 记录的线格式（唯一实现）
//
// ABI 记录（小端，单条，前置 total_len 便于用户态逐条步进）：
//   total_len u32 | id u32 | type u8 | flags u32 | ver_maj/min/pat u16x3
//   | dep_count u32 | process_refcount u32 | source u8 | min_kernel_abi u16
//   | name[64] | bundle_id: u32 len + bytes | path: u32 len + bytes
//   | manifest_hash[32] | runtime_count u32 + ids u32*
//
// 内核 SYS_BUNDLE_QUERY/LIST 与用户态 fpmd 必须产出完全相同的字节；
// 任何偏移修改只改本文件。

use crate::entry::BundleEntry;
use alloc::vec::Vec;

pub fn encode_record(e: &BundleEntry) -> Vec<u8> {
    let mut out = Vec::new();
    let body_start = out.len();
    // 占位 total_len，最后回填。
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&e.id.to_le_bytes());
    out.push(e.type_);
    out.extend_from_slice(&e.flags.to_le_bytes());
    out.extend_from_slice(&e.version_major.to_le_bytes());
    out.extend_from_slice(&e.version_minor.to_le_bytes());
    out.extend_from_slice(&e.version_patch.to_le_bytes());
    out.extend_from_slice(&e.dep_count.to_le_bytes());
    out.extend_from_slice(&e.process_refcount.to_le_bytes());
    out.push(e.source_type);
    out.extend_from_slice(&e.min_kernel_abi.to_le_bytes());
    out.extend_from_slice(&e.name);
    out.extend_from_slice(&(e.bundle_id.len() as u32).to_le_bytes());
    out.extend_from_slice(e.bundle_id.as_bytes());
    out.extend_from_slice(&(e.path.len() as u32).to_le_bytes());
    out.extend_from_slice(e.path.as_bytes());
    out.extend_from_slice(&e.integrity.manifest_hash);
    // 追加 receipt 绑定（migrate-runtimes / rollback / gc 需要）。
    out.extend_from_slice(&(e.resolved_runtime_ids.len() as u32).to_le_bytes());
    for id in &e.resolved_runtime_ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
    let total = (out.len() - body_start) as u32;
    out[0..4].copy_from_slice(&total.to_le_bytes());
    out
}
