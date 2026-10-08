use alloc::{boxed::Box, vec::Vec};
use crate::os;

use crate::generation;

const CACHE_PATH: &[u8] = b"/State/cache/dynlinker.socache\0";
const SHARED_INDEX_PATH: &[u8] = b"/State/cache/dynlinker.shared.index\0";
pub(crate) const SHARED_IMAGE_PATH: &[u8] = b"/State/cache/dynlinker.shared\0";
const HEADER: &[u8] = b"FORMAOS-SOCACHE 1";
const MAX_CACHE_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(crate) struct CacheEntry {
    pub(crate) path: Vec<u8>,
    pub(crate) digest: [u8; 32],
    pub(crate) packed: Option<PackedImage>,
}

#[derive(Clone)]
pub(crate) struct PackedImage {
    pub(crate) digest: [u8; 32],
    pub(crate) offset: u64,
    pub(crate) length: u64,
    pub(crate) min_vaddr: u64,
    pub(crate) max_vaddr: u64,
    pub(crate) exports: Vec<PackedExport>,
    pub(crate) relocations: Vec<PackedRelocation>,
}

#[derive(Clone)]
pub(crate) struct PackedExport {
    pub(crate) name: Vec<u8>,
    pub(crate) value: u64,
    pub(crate) size: u64,
    pub(crate) binding: u8,
    pub(crate) kind: u8,
}

#[derive(Clone)]
pub(crate) struct PackedRelocation {
    pub(crate) offset: u64,
    pub(crate) kind: u32,
    pub(crate) symbol: u32,
    pub(crate) addend: i64,
}

impl PackedImage {
    pub(crate) fn validate(&self, image: &crate::types::Image) -> bool {
        let Some(min) = image.start.checked_sub(image.base) else {
            return false;
        };
        let Some(max) = image.end.checked_sub(image.base) else {
            return false;
        };
        if min != self.min_vaddr || max != self.max_vaddr {
            return false;
        }
        self.exports.iter().all(|export| {
            export.value >= self.min_vaddr && export.value < self.max_vaddr && export.binding <= 2
        }) && self.relocations.iter().all(|relocation| {
            relocation.offset >= self.min_vaddr && relocation.offset < self.max_vaddr
        })
    }
}

/// Build-time system-library metadata. This is deliberately only an index and
/// identity check: it does not claim that regular ELF mappings are physically
/// shared before the kernel exposes file-backed shared pages.
pub(crate) struct SystemCache {
    entries: Vec<(Vec<u8>, CacheEntry)>,
}

impl SystemCache {
    pub(crate) fn load() -> Option<Box<Self>> {
        let generation = generation::Generation::load();
        if generation::Generation::present() && generation.is_none() {
            return None;
        }
        let packed = read_path(SHARED_INDEX_PATH).and_then(|raw| parse_packed_index(&raw));
        let cache = Self::parse(&read_cache_file()?, packed.as_deref())?;
        if let Some(generation) = generation {
            let identities = cache
                .entries
                .iter()
                .map(|(_, entry)| entry)
                .map(|entry| generation::ImageIdentity {
                    digest: entry.digest,
                })
                .collect::<Vec<_>>();
            if !generation.contains_all(&identities) {
                return None;
            }
            if let Some(expected) = generation.shared_digest() {
                let shared = read_path(b"/State/cache/dynlinker.shared\0")?;
                if crate::image::sha256(&shared) != expected {
                    return None;
                }
            }
        }
        Some(cache)
    }

    /// Parse the cache without depending on the signed generation metadata.
    /// Callers on this path remain untrusted and must use each entry's digest
    /// when loading the image; this function never authorizes a raw mapping.
    pub(crate) fn load_untrusted() -> Option<Box<Self>> {
        // The untrusted startup path verifies and loads each ELF directly.
        // It does not install packed shared pages, so parsing the complete
        // export/relocation index only adds allocations and filesystem I/O.
        let Some(raw) = read_cache_file() else {
            return None;
        };
        let Some(cache) = Self::parse(&raw, None) else {
            return None;
        };
        Some(cache)
    }

    pub(crate) fn lookup(&self, name: &[u8]) -> Option<CacheEntry> {
        self.entries
            .iter()
            .find(|(entry_name, _)| entry_name.as_slice() == name)
            .map(|(_, entry)| entry.clone())
    }

    pub(crate) fn lookup_ref(&self, name: &[u8]) -> Option<&CacheEntry> {
        self.entries
            .iter()
            .find(|(entry_name, _)| entry_name.as_slice() == name)
            .map(|(_, entry)| entry)
    }

    pub(crate) fn lookup_path(&self, path: &[u8]) -> Option<CacheEntry> {
        let name = path.rsplit(|byte| *byte == b'/').next()?;
        let entry = self
            .entries
            .iter()
            .find(|(entry_name, _)| entry_name.as_slice() == name)
            .map(|(_, entry)| entry)?;
        (entry.path == path).then(|| entry.clone())
    }

    fn parse(
        raw: &[u8],
        packed: Option<&[(Vec<u8>, PackedImage)]>,
    ) -> Option<Box<Self>> {
        let mut lines = raw.split(|byte| *byte == b'\n');
        if lines.next()? != HEADER {
            return None;
        }
        let mut entries = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let (hex, path) = split_entry(line)?;
            let digest = decode_digest(hex)?;
            let name = path.rsplit(|byte| *byte == b'/').next()?;
            if name.is_empty() || !path.starts_with(b"/System/lib/") {
                return None;
            }
            let name = name.to_vec();
            if entries.iter().any(|(entry_name, _)| *entry_name == name) {
                return None;
            }
            let packed = packed.and_then(|entries| {
                entries
                    .iter()
                    .find(|(entry_path, _)| entry_path.as_slice() == path)
                    .map(|(_, entry)| entry)
            });
            entries.push((
                    name,
                    CacheEntry {
                        path: path.to_vec(),
                        digest,
                        packed: packed.filter(|entry| entry.digest == digest).cloned(),
                    },
                ));
        }
        Some(Box::new(Self { entries }))
    }
}

fn parse_packed_index(raw: &[u8]) -> Option<Vec<(Vec<u8>, PackedImage)>> {
    let mut lines = raw.split(|byte| *byte == b'\n');
    if lines.next()? != b"FORMAOS-SHARED 1" || lines.next()? != b"PAGESIZE=4096" {
        return None;
    }
    let mut entries: Vec<(Vec<u8>, PackedImage)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split(|byte| *byte == b' ');
        match fields.next()? {
            b"LAYOUT" => {
                let path = fields.next()?;
                let min_vaddr = parse_u64(fields.next()?)?;
                let max_vaddr = parse_u64(fields.next()?)?;
                if fields.next().is_some() {
                    return None;
                }
                let entry = entries
                    .iter_mut()
                    .find(|(entry_path, _)| entry_path.as_slice() == path)
                    .map(|(_, entry)| entry)?;
                entry.min_vaddr = min_vaddr;
                entry.max_vaddr = max_vaddr;
            }
            b"EXPORT" => {
                let path = fields.next()?;
                let export = PackedExport {
                    name: decode_hex_bytes(fields.next()?)?,
                    value: parse_u64(fields.next()?)?,
                    size: parse_u64(fields.next()?)?,
                    binding: parse_u64(fields.next()?)? as u8,
                    kind: parse_u64(fields.next()?)? as u8,
                };
                if fields.next().is_some() {
                    return None;
                }
                entries
                    .iter_mut()
                    .find(|(entry_path, _)| entry_path.as_slice() == path)
                    .map(|(_, entry)| entry.exports.push(export))?;
            }
            b"RELOC" => {
                let path = fields.next()?;
                let relocation = PackedRelocation {
                    offset: parse_u64(fields.next()?)?,
                    kind: parse_u64(fields.next()?)? as u32,
                    symbol: parse_u64(fields.next()?)? as u32,
                    addend: parse_i64(fields.next()?)?,
                };
                if fields.next().is_some() {
                    return None;
                }
                entries
                    .iter_mut()
                    .find(|(entry_path, _)| entry_path.as_slice() == path)
                    .map(|(_, entry)| entry.relocations.push(relocation))?;
            }
            digest => {
                let digest = decode_digest(digest)?;
                let path = fields.next()?;
                let offset = parse_u64(fields.next()?)?;
                let length = parse_u64(fields.next()?)?;
                if fields.next().is_some()
                    || path.is_empty()
                    || !path.starts_with(b"/System/lib/")
                    || offset % 4096 != 0
                    || length == 0
                {
                    return None;
                }
                if entries.iter().any(|(entry_path, _)| entry_path.as_slice() == path) {
                    return None;
                }
                entries.push((
                        path.to_vec(),
                        PackedImage {
                            digest,
                            offset,
                            length,
                            min_vaddr: u64::MAX,
                            max_vaddr: 0,
                            exports: Vec::new(),
                            relocations: Vec::new(),
                        },
                    ));
            }
        }
    }
    Some(entries)
}

fn parse_u64(value: &[u8]) -> Option<u64> {
    core::str::from_utf8(value).ok()?.parse().ok()
}

fn parse_i64(value: &[u8]) -> Option<i64> {
    core::str::from_utf8(value).ok()?.parse().ok()
}

fn decode_hex_bytes(value: &[u8]) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(value.len() / 2).ok()?;
    for pair in value.chunks_exact(2) {
        bytes.push((hex_value(pair[0])? << 4) | hex_value(pair[1])?);
    }
    Some(bytes)
}

fn read_path(path: &[u8]) -> Option<Box<Vec<u8>>> {
    let fd = os::open(path, os::O_RDONLY);
    if fd < 0 {
        return None;
    }
    let mut stat = os::FileStat::default();
    // The shared image is an ELF payload, not the small text cache index.
    // Do not impose the old 256 MiB ceiling here: allocation failure, checked
    // ELF ranges, and the kernel's mapping policy are the actual bounds.
    if os::fstat(fd as u32, &mut stat) < 0 {
        let _ = os::close(fd as u32);
        return None;
    }
    let size = usize::try_from(stat.size).ok()?;
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        let _ = os::close(fd as u32);
        return None;
    }
    bytes.resize(size, 0);
    let mut offset = 0usize;
    while offset < size {
        let count = os::read(fd as u32, &mut bytes[offset..]);
        if count <= 0 {
            let _ = os::close(fd as u32);
            return None;
        }
        offset = offset.checked_add(count as usize)?;
    }
    let _ = os::close(fd as u32);
    Some(Box::new(bytes))
}

fn read_cache_file() -> Option<Box<Vec<u8>>> {
    let fd = os::open(CACHE_PATH, os::O_RDONLY);
    if fd < 0 {
        return None;
    }
    let mut stat = os::FileStat::default();
    if os::fstat(fd as u32, &mut stat) < 0 || stat.size > MAX_CACHE_BYTES as u64 {
        let _ = os::close(fd as u32);
        return None;
    }
    let size = match usize::try_from(stat.size) {
        Ok(size) => size,
        Err(_) => {
            let _ = os::close(fd as u32);
            return None;
        }
    };
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        let _ = os::close(fd as u32);
        return None;
    }
    bytes.resize(size, 0);
    let mut offset = 0usize;
    while offset < bytes.len() {
        let count = os::read(fd as u32, &mut bytes[offset..]);
        if count <= 0 {
            let _ = os::close(fd as u32);
            return None;
        }
        offset = match offset.checked_add(count as usize) {
            Some(next) => next,
            None => {
                let _ = os::close(fd as u32);
                return None;
            }
        };
    }
    let _ = os::close(fd as u32);
    let bytes = Box::new(bytes);
    Some(bytes)
}

fn split_entry(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let separator = line.iter().position(|byte| *byte == b' ')?;
    let (digest, suffix) = line.split_at(separator);
    let path = suffix.get(1..)?;
    if digest.len() != 64 || path.is_empty() || path.contains(&b' ') {
        return None;
    }
    Some((digest, path))
}

fn decode_digest(hex: &[u8]) -> Option<[u8; 32]> {
    let mut digest = [0u8; 32];
    for (index, value) in digest.iter_mut().enumerate() {
        *value = (hex_value(*hex.get(index * 2)?)? << 4) | hex_value(*hex.get(index * 2 + 1)?)?;
    }
    Some(digest)
}

fn hex_value(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        _ => None,
    }
}

/// 流式装载来源:打包条目在共享镜像内的区间。只携带偏移/长度,
/// 不克隆导出与重定位表。
#[derive(Clone, Copy)]
pub(crate) struct PackedStreamSource {
    pub(crate) offset: u64,
    pub(crate) length: u64,
}

/// 按路径查打包条目的流式装载区间:先整路径(去结尾 NUL)匹配,再按
/// 基名匹配。索引缺失或条目未打包时返回 None,调用方回退逐库 open,
/// 装载语义不变。
pub(crate) fn packed_stream_source(path: &[u8]) -> Option<PackedStreamSource> {
    let trimmed: &[u8] = if path.last() == Some(&0) {
        &path[..path.len() - 1]
    } else {
        path
    };
    let name = trimmed.rsplit(|byte| *byte == b'/').next()?;
    let raw = read_path(SHARED_INDEX_PATH)?;
    let entries = parse_packed_index(&raw)?;
    let hit = entries
        .iter()
        .find(|(entry_path, _)| entry_path.as_slice() == trimmed)
        .or_else(|| {
            entries
                .iter()
                .find(|(entry_path, _)| entry_path.rsplit(|byte| *byte == b'/').next() == Some(name))
        })?;
    Some(PackedStreamSource {
        offset: hit.1.offset,
        length: hit.1.length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_keys_system_library_entries() {
        let raw = b"FORMAOS-SOCACHE 1\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef /System/lib/libexample.so\n";
        let cache = SystemCache::parse(raw, None).unwrap();
        let entry = cache.lookup(b"libexample.so").unwrap();
        assert_eq!(entry.path, b"/System/lib/libexample.so");
        assert_eq!(entry.digest[0], 0x01);
        assert!(cache.lookup(b"missing.so").is_none());
    }

    #[test]
    fn rejects_paths_outside_system_library_directory() {
        let raw = b"FORMAOS-SOCACHE 1\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef /tmp/libexample.so\n";
        assert!(SystemCache::parse(raw, None).is_none());
    }

    #[test]
    fn parses_page_aligned_packed_entries() {
        let raw = b"FORMAOS-SHARED 1\nPAGESIZE=4096\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef /System/lib/libexample.so 4096 8192\n";
        let packed = parse_packed_index(raw).unwrap();
        let entry = &packed
            .iter()
            .find(|(name, _)| name == b"/System/lib/libexample.so")
            .unwrap()
            .1;
        assert_eq!(entry.offset, 4096);
        assert_eq!(entry.length, 8192);
    }

    #[test]
    fn rejects_unaligned_packed_entries() {
        let raw = b"FORMAOS-SHARED 1\nPAGESIZE=4096\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef /System/lib/libexample.so 1 8192\n";
        assert!(parse_packed_index(raw).is_none());
    }
}
