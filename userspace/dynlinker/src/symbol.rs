use alloc::vec::Vec;
use core::{mem, ptr, slice};

use crate::types::{Image, ImageId, Sym, SymbolScope};

/// Reusable graph-work buffers for relocation and dlsym lookups.  The loader
/// is serialized by the manager transaction, so one scratch instance can be
/// safely reused across the hot path without a heap allocation per symbol.
pub(crate) struct LookupScratch {
    queue: Vec<usize>,
    head: usize,
    seen: Vec<u32>,
    generation: u32,
}

impl LookupScratch {
    pub(crate) const fn new() -> Self {
        Self {
            queue: Vec::new(),
            head: 0,
            seen: Vec::new(),
            generation: 0,
        }
    }
    fn begin(&mut self, len: usize, root: usize) -> bool {
        if root >= len {
            return false;
        }
        self.queue.clear();
        self.head = 0;
        if self.seen.len() < len {
            self.seen.resize(len, 0);
        }
        self.generation = self.generation.wrapping_add(1).max(1);
        self.queue.push(root);
        true
    }
    fn take_next(&mut self) -> Option<usize> {
        let value = *self.queue.get(self.head)?;
        self.head += 1;
        Some(value)
    }
    fn mark_seen(&mut self, index: usize) -> bool {
        if self.seen[index] == self.generation {
            return false;
        }
        self.seen[index] = self.generation;
        true
    }
    fn push(&mut self, index: usize) {
        self.queue.push(index);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Verdef {
    version: u16,
    flags: u16,
    index: u16,
    cnt: u16,
    hash: u32,
    aux: u32,
    next: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Verdaux {
    name: u32,
    next: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Verneed {
    version: u16,
    cnt: u16,
    file: u32,
    aux: u32,
    next: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Vernaux {
    hash: u32,
    flags: u16,
    other: u16,
    name: u32,
    next: u32,
}

const STB_GLOBAL: u8 = 1;
pub(crate) const STB_WEAK: u8 = 2;
const STT_TLS: u8 = 6;
const STV_INTERNAL: u8 = 1;
const STV_HIDDEN: u8 = 2;

/// Read an unaligned POD value from a validated mapped ELF image.  Keeping
/// the raw-pointer conversion here makes the parser use checked addresses
/// everywhere else.
fn read_pod<T: Copy>(object: &Image, address: u64) -> Option<T> {
    let bytes = u64::try_from(mem::size_of::<T>()).ok()?;
    if !object.contains(address, bytes) {
        return None;
    }
    // SAFETY: `Image::contains` verified that the complete value lies in a
    // live PT_LOAD mapping. ELF records need not be naturally aligned.
    Some(unsafe { ptr::read_unaligned(address as *const T) })
}

#[inline]
fn read_u16(object: &Image, address: u64) -> Option<u16> {
    read_pod(object, address)
}

#[inline]
fn read_u32(object: &Image, address: u64) -> Option<u32> {
    read_pod(object, address)
}

#[inline]
fn read_u64(object: &Image, address: u64) -> Option<u64> {
    read_pod(object, address)
}

fn gnu_hash(name: &[u8]) -> u32 {
    name.iter().fold(5381u32, |hash, byte| {
        hash.wrapping_mul(33).wrapping_add(*byte as u32)
    })
}

fn sysv_hash(name: &[u8]) -> u32 {
    let mut hash = 0u32;
    for byte in name {
        hash = hash.wrapping_shl(4).wrapping_add(*byte as u32);
        let high = hash & 0xf000_0000;
        if high != 0 {
            hash ^= high >> 24;
            hash &= !high;
        }
    }
    hash
}

pub(crate) fn str_at<'a>(object: &'a Image, offset: u64) -> Option<&'a [u8]> {
    if object.strtab == 0 || offset > 1 << 30 {
        return None;
    }
    let address = object.strtab.checked_add(offset)?;
    if !object.contains(address, 1) {
        return None;
    }
    let available = usize::try_from(object.end.checked_sub(address)?).ok()?;
    let length = available.min(4096);
    // SAFETY: `address..address + length` was bounded by the mapped image.
    let bytes = unsafe { slice::from_raw_parts(address as *const u8, length) };
    let nul = bytes.iter().position(|byte| *byte == 0)?;
    Some(&bytes[..nul])
}

pub(crate) fn count(object: &Image) -> usize {
    if object.nsyms != 0 {
        return object.nsyms;
    }
    if object.hash != 0 {
        let count = match object
            .hash
            .checked_add(4)
            .and_then(|address| read_u32(object, address))
        {
            Some(count) => count as usize,
            None => return 0,
        };
        let bytes = (count as u64).saturating_mul(mem::size_of::<Sym>() as u64);
        return object
            .contains(object.symtab, bytes)
            .then_some(count)
            .unwrap_or(0);
    }
    if object.gnu_hash == 0 {
        return 0;
    }
    let buckets = match read_u32(object, object.gnu_hash) {
        Some(value) => value as usize,
        None => return 0,
    };
    let first = match object
        .gnu_hash
        .checked_add(4)
        .and_then(|address| read_u32(object, address))
    {
        Some(value) => value as usize,
        None => return 0,
    };
    let bloom = match object
        .gnu_hash
        .checked_add(8)
        .and_then(|address| read_u32(object, address))
    {
        Some(value) => value as usize,
        None => return 0,
    };
    let bucket_table = match object
        .gnu_hash
        .checked_add(16)
        .and_then(|value| value.checked_add(bloom as u64 * 8))
    {
        Some(value) => value,
        None => return 0,
    };
    let chain_table = match bucket_table.checked_add(buckets as u64 * 4) {
        Some(value) => value,
        None => return 0,
    };
    if !object.contains(bucket_table, buckets as u64 * 4) {
        return 0;
    }
    // GNU hash buckets point into one shared chain table. The largest bucket
    // value is the only chain that can contain the final dynsym entry; walking
    // the full chain bound once per bucket turns large symbol tables into an
    // accidental O(buckets * symbols) loader stall.
    let mut maximum_bucket = first;
    for index in 0..buckets {
        let bucket = match read_u32(object, bucket_table + index as u64 * 4) {
            Some(value) => value as usize,
            None => return 0,
        };
        if bucket >= first {
            maximum_bucket = maximum_bucket.max(bucket);
        }
    }
    if maximum_bucket < first {
        return first;
    }
    let max_chain = object
        .end
        .saturating_sub(chain_table)
        .checked_div(4)
        .unwrap_or(0) as usize;
    let mut symbol = maximum_bucket;
    for _ in 0..max_chain {
        let chain_index = match symbol.checked_sub(first) {
            Some(index) => index,
            None => return 0,
        };
        let chain = match read_u32(object, chain_table + chain_index as u64 * 4) {
            Some(value) => value,
            None => return 0,
        };
        if chain & 1 != 0 {
            return symbol + 1;
        }
        symbol = match symbol.checked_add(1) {
            Some(value) => value,
            None => return 0,
        };
    }
    0
}

fn symbol_at(object: &Image, index: usize) -> Option<Sym> {
    let address = object
        .symtab
        .checked_add(index as u64 * mem::size_of::<Sym>() as u64)?;
    read_pod(object, address)
}

pub(crate) fn version_index(object: &Image, symbol: usize) -> u16 {
    if object.versym == 0 {
        return 1;
    }
    let address = match object.versym.checked_add(symbol as u64 * 2) {
        Some(address) if object.contains(address, 2) => address,
        _ => return 1,
    };
    read_u16(object, address).unwrap_or(1) & 0x7fff
}

fn version_name<'a>(object: &'a Image, wanted: u16) -> Option<&'a [u8]> {
    if wanted <= 1 {
        return None;
    }
    if object.verdef != 0 {
        let mut at = object.verdef;
        for _ in 0..object.verdefnum.min(256) {
            if !object.contains(at, mem::size_of::<Verdef>() as u64) {
                return None;
            }
            let definition = read_pod::<Verdef>(object, at)?;
            if definition.index == wanted {
                let aux = at.checked_add(definition.aux as u64)?;
                if !object.contains(aux, mem::size_of::<Verdaux>() as u64) {
                    return None;
                }
                let entry = read_pod::<Verdaux>(object, aux)?;
                return str_at(object, entry.name as u64);
            }
            if definition.next == 0 {
                break;
            }
            at = at.checked_add(definition.next as u64)?;
        }
    }
    if object.verneed != 0 {
        let mut at = object.verneed;
        for _ in 0..object.verneednum.min(256) {
            if !object.contains(at, mem::size_of::<Verneed>() as u64) {
                return None;
            }
            let need = read_pod::<Verneed>(object, at)?;
            let mut aux = at.checked_add(need.aux as u64)?;
            for _ in 0..need.cnt.min(256) {
                if !object.contains(aux, mem::size_of::<Vernaux>() as u64) {
                    return None;
                }
                let entry = read_pod::<Vernaux>(object, aux)?;
                if entry.other == wanted {
                    return str_at(object, entry.name as u64);
                }
                if entry.next == 0 {
                    break;
                }
                aux = aux.checked_add(entry.next as u64)?;
            }
            if need.next == 0 {
                break;
            }
            at = at.checked_add(need.next as u64)?;
        }
    }
    None
}

fn exported(symbol: &Sym) -> bool {
    let binding = symbol.info >> 4;
    let visibility = symbol.other & 3;
    symbol.shndx != 0
        && (binding == STB_GLOBAL || binding == STB_WEAK)
        && visibility != STV_INTERNAL
        && visibility != STV_HIDDEN
}

/// Global lookup follows the initial link-map order. Strong definitions win;
/// a weak definition is retained only when no strong definition exists.
pub(crate) fn lookup(images: &[Image], name: &[u8]) -> Option<u64> {
    let mut weak = None;
    for object in images {
        if let Some((address, strong)) = lookup_object(object, name) {
            if strong {
                return Some(address);
            }
            weak = Some(address);
        }
    }
    weak
}

/// Lookup restricted to the caller-provided global scope bitmap. This keeps
/// RTLD_LOCAL exports out of dlsym(NULL, ...) without changing handle-local
/// dependency lookup.
pub(crate) fn lookup_visible(images: &[Image], visible: &[bool], name: &[u8]) -> Option<u64> {
    let mut weak = None;
    for (index, object) in images.iter().enumerate() {
        if !visible.get(index).copied().unwrap_or(false) {
            continue;
        }
        if let Some((address, strong)) = lookup_object(object, name) {
            if strong {
                return Some(address);
            }
            weak = Some(address);
        }
    }
    weak
}

/// Global lookup variant that evaluates visibility while scanning and does
/// not allocate a per-image bitmap.
pub(crate) fn lookup_visible_by(
    images: &[Image],
    name: &[u8],
    visible: impl Fn(usize, &Image) -> bool,
) -> Option<u64> {
    let mut weak = None;
    for (index, object) in images.iter().enumerate() {
        if !visible(index, object) {
            continue;
        }
        if let Some((address, strong)) = lookup_object(object, name) {
            if strong {
                return Some(address);
            }
            weak = Some(address);
        }
    }
    weak
}

/// RTLD_NEXT-style lookup over an explicitly filtered scope.
///
/// `start` is the image-vector position immediately after the caller.  The
/// caller is excluded even if it exports the requested symbol; candidates are
/// additionally filtered by the caller's namespace and symbol scope.
pub(crate) fn lookup_next_visible(
    images: &[Image],
    nodes: &[crate::types::LinkMapNode],
    namespace: &crate::types::Namespace,
    name: &[u8],
    start: usize,
) -> Option<u64> {
    let mut weak = None;
    for (index, object) in images.iter().enumerate().skip(start) {
        if object.end <= object.start
            || !namespace.members.contains(&object.id)
            || nodes
                .get(index)
                .map_or(true, |node| node.scope != SymbolScope::Global)
        {
            continue;
        }
        if let Some((address, strong)) = lookup_object(object, name) {
            if strong {
                return Some(address);
            }
            weak = Some(address);
        }
    }
    weak
}

fn lookup_object(object: &Image, name: &[u8]) -> Option<(u64, bool)> {
    lookup_object_version(object, name, None)
}

/// Return the nearest exported symbol at or below an address in `object`.
/// This is intentionally a tooling path; normal relocation continues to use
/// the hash tables above.
pub(crate) fn nearest_symbol(object: &Image, address: u64) -> Option<(&[u8], u64)> {
    let mut result = None;
    for index in 0..count(object) {
        let symbol = symbol_at(object, index)?;
        if !exported(&symbol) {
            continue;
        }
        let symbol_address = object.base.checked_add(symbol.value)?;
        if symbol_address > address {
            continue;
        }
        if let Some((_, current)) = result {
            if symbol_address <= current {
                continue;
            }
        }
        result = Some((str_at(object, symbol.name as u64)?, symbol_address));
    }
    result
}

fn matching_address(
    object: &Image,
    index: usize,
    name: &[u8],
    wanted: Option<&[u8]>,
) -> Option<(u64, bool)> {
    let symbol = symbol_at(object, index)?;
    if !exported(&symbol)
        || !str_at(object, symbol.name as u64).map_or(false, |candidate| candidate == name)
    {
        return None;
    }
    if let Some(wanted) = wanted {
        let version = version_name(object, version_index(object, index));
        if version.map_or(true, |version| version != wanted) {
            return None;
        }
    }
    object
        .base
        .checked_add(symbol.value)
        .map(|address| (address, symbol.info >> 4 == STB_GLOBAL))
}

/// Search the GNU hash table directly.  The loader previously used this
/// table only to count symbols, then scanned every `.dynsym` entry.
fn lookup_gnu_object_version(
    object: &Image,
    name: &[u8],
    wanted: Option<&[u8]>,
) -> Option<(u64, bool)> {
    if !object.contains(object.gnu_hash, 16) {
        return None;
    }
    let header = object.gnu_hash;
    let buckets = read_u32(object, header)? as usize;
    let first = read_u32(object, header.checked_add(4)?)? as usize;
    let bloom_words = read_u32(object, header.checked_add(8)?)? as usize;
    let bloom_shift = read_u32(object, header.checked_add(12)?)?;
    if buckets == 0 || bloom_words == 0 || bloom_shift >= 32 {
        return None;
    }
    let bloom_table = header.checked_add(16)?;
    let bloom_bytes = (bloom_words as u64).checked_mul(8)?;
    let bucket_bytes = (buckets as u64).checked_mul(4)?;
    let bucket_table = bloom_table.checked_add(bloom_bytes)?;
    let chain_table = bucket_table.checked_add(bucket_bytes)?;
    if !object.contains(bloom_table, bloom_bytes) || !object.contains(bucket_table, bucket_bytes) {
        return None;
    }
    let hash = gnu_hash(name);
    let bloom_offset = ((hash as usize / 64) % bloom_words).checked_mul(8)? as u64;
    let bloom = read_u64(object, bloom_table.checked_add(bloom_offset)?)?;
    let mask = (1u64 << (hash % 64)) | (1u64 << ((hash >> bloom_shift) % 64));
    if bloom & mask != mask {
        return None;
    }
    let bucket_offset = (hash as usize % buckets).checked_mul(4)? as u64;
    let mut index = read_u32(object, bucket_table.checked_add(bucket_offset)?)? as usize;
    if index < first {
        return None;
    }
    let mut weak = None;
    let max_chain = object
        .end
        .saturating_sub(chain_table)
        .checked_div(4)
        .unwrap_or(0) as usize;
    for _ in 0..max_chain {
        let chain_offset = index.checked_sub(first)?.checked_mul(4)? as u64;
        let chain = read_u32(object, chain_table.checked_add(chain_offset)?)?;
        if (chain & !1) == (hash & !1) {
            if let Some((address, strong)) = matching_address(object, index, name, wanted) {
                if strong {
                    return Some((address, true));
                }
                weak = Some((address, false));
            }
        }
        if chain & 1 != 0 {
            return weak;
        }
        index = index.checked_add(1)?;
    }
    None
}

fn lookup_sysv_object_version(
    object: &Image,
    name: &[u8],
    wanted: Option<&[u8]>,
) -> Option<(u64, bool)> {
    if !object.contains(object.hash, 8) {
        return None;
    }
    let buckets = read_u32(object, object.hash)? as usize;
    let chains = read_u32(object, object.hash.checked_add(4)?)? as usize;
    if buckets == 0 {
        return None;
    }
    let bucket_table = object.hash.checked_add(8)?;
    let bucket_bytes = (buckets as u64).checked_mul(4)?;
    let chain_bytes = (chains as u64).checked_mul(4)?;
    let chain_table = bucket_table.checked_add(bucket_bytes)?;
    if !object.contains(bucket_table, bucket_bytes) || !object.contains(chain_table, chain_bytes) {
        return None;
    }
    let bucket_offset = (sysv_hash(name) as usize % buckets).checked_mul(4)? as u64;
    let mut index = read_u32(object, bucket_table.checked_add(bucket_offset)?)? as usize;
    let mut weak = None;
    for _ in 0..chains {
        if index == 0 || index >= chains {
            return weak;
        }
        if let Some((address, strong)) = matching_address(object, index, name, wanted) {
            if strong {
                return Some((address, true));
            }
            weak = Some((address, false));
        }
        let chain_offset = index.checked_mul(4)? as u64;
        index = read_u32(object, chain_table.checked_add(chain_offset)?)? as usize;
    }
    None
}

fn lookup_object_version(
    object: &Image,
    name: &[u8],
    wanted: Option<&[u8]>,
) -> Option<(u64, bool)> {
    if object.gnu_hash != 0 {
        if let Some(result) = lookup_gnu_object_version(object, name, wanted) {
            return Some(result);
        }
        // Forma's build pipeline may rename a small, explicit ABI export in
        // the final ELF string table (for example forma_umodti3 -> __umodti3).
        // The loader's GNU hash is intentionally immutable at runtime, so a
        // renamed entry can miss the hash chain even though its dynsym entry
        // is valid.  Keep the normal hash path fast and only scan on misses.
        return lookup_linear_object_version(object, name, wanted);
    }
    if object.hash != 0 {
        if let Some(result) = lookup_sysv_object_version(object, name, wanted) {
            return Some(result);
        }
        return lookup_linear_object_version(object, name, wanted);
    }
    lookup_linear_object_version(object, name, wanted)
}

fn lookup_linear_object_version(
    object: &Image,
    name: &[u8],
    wanted: Option<&[u8]>,
) -> Option<(u64, bool)> {
    let mut weak = None;
    for index in 0..count(object) {
        if let Some((address, strong)) = matching_address(object, index, name, wanted) {
            if strong {
                return Some((address, true));
            }
            weak = Some((address, false));
        }
    }
    weak
}

pub(crate) fn lookup_version(
    images: &[Image],
    source: &Image,
    index: usize,
    name: &[u8],
) -> Option<u64> {
    let wanted = version_name(source, version_index(source, index));
    let mut weak = None;
    for object in images {
        if let Some((address, strong)) = lookup_object_version(object, name, wanted) {
            if strong {
                return Some(address);
            }
            weak = Some(address);
        }
    }
    if wanted.is_some() {
        return weak;
    }
    weak.or_else(|| lookup(images, name))
}

/// Resolve an undefined reference using the dyld-style two-level preference:
/// search the consumer and its DT_NEEDED closure before consulting the flat
/// compatibility namespace. The provider identity is returned alongside the
/// address so callers can retain the binding decision.
pub(crate) fn lookup_version_in(
    images: &[Image],
    source: &Image,
    index: usize,
    name: &[u8],
) -> Option<(u64, Option<ImageId>)> {
    let root = source.id.as_usize();
    if root >= images.len() {
        return lookup_version(images, source, index, name)
            .map(|address| (address, provider_for_address(images, address)));
    }
    let wanted = version_name(source, version_index(source, index));
    let mut queue = alloc::vec![root];
    let mut seen = alloc::vec![false; images.len()];
    let mut weak = None;
    let mut head = 0;
    while head < queue.len() {
        let object_id = queue[head];
        head += 1;
        if seen[object_id] {
            continue;
        }
        seen[object_id] = true;
        if let Some((address, strong)) = lookup_object_version(&images[object_id], name, wanted) {
            if strong {
                return Some((address, Some(images[object_id].id)));
            }
            weak = Some((address, Some(images[object_id].id)));
        }
        for needed in &images[object_id].needed {
            let Some(needed) = str_at(&images[object_id], *needed) else {
                continue;
            };
            if let Some(dep) = images
                .iter()
                .position(|image| image.soname == needed || image.name == needed)
            {
                queue.push(dep);
            }
        }
    }
    if let Some(value) = weak {
        return Some(value);
    }
    None
}

pub(crate) fn resolve_in_namespace(
    images: &[Image],
    namespaces: &[crate::types::Namespace],
    namespace_id: usize,
    scope: SymbolScope,
    name: &[u8],
    caller: Option<usize>,
) -> Option<u64> {
    let mut scratch = LookupScratch::new();
    resolve_in_namespace_scratch(
        images,
        namespaces,
        namespace_id,
        scope,
        name,
        caller,
        &mut scratch,
    )
}

pub(crate) fn resolve_in_namespace_scratch(
    images: &[Image],
    namespaces: &[crate::types::Namespace],
    namespace_id: usize,
    scope: SymbolScope,
    name: &[u8],
    caller: Option<usize>,
    scratch: &mut LookupScratch,
) -> Option<u64> {
    match scope {
        SymbolScope::Global => {
            let mut current = Some(namespace_id);
            while let Some(id) = current {
                let namespace = namespaces.get(id)?;
                if let Some(value) = lookup_visible_by(images, name, |_, image| {
                    namespace.members.contains(&image.id) && image.end > image.start
                }) {
                    return Some(value);
                }
                current = namespace.parent;
            }
            None
        }
        SymbolScope::Local => {
            let caller = caller?;
            let source = images.get(caller)?;
            lookup_version_in_namespace_scratch(
                images,
                namespaces,
                namespace_id,
                source,
                0,
                name,
                scratch,
            )
            .map(|(value, _)| value)
        }
    }
}

fn provider_for_address(images: &[Image], address: u64) -> Option<ImageId> {
    images
        .iter()
        .find(|image| image.contains(address, 1))
        .map(|image| image.id)
}

/// Resolve a symbol in one image's dependency scope. The image itself is
/// searched first, followed by its transitive DT_NEEDED closure.
pub(crate) fn lookup_in(images: &[Image], root: usize, name: &[u8]) -> Option<u64> {
    if root >= images.len() {
        return None;
    }
    let mut queue = alloc::vec![root];
    let mut seen = alloc::vec![false; images.len()];
    let mut head = 0usize;
    let mut weak = None;
    while head < queue.len() {
        let index = queue[head];
        head += 1;
        if seen.get(index).copied().unwrap_or(true) {
            continue;
        }
        seen[index] = true;
        if let Some((address, strong)) = lookup_object(&images[index], name) {
            if strong {
                return Some(address);
            }
            weak = Some(address);
        }
        for needed in &images[index].needed {
            let needed = match str_at(&images[index], *needed) {
                Some(needed) => needed,
                None => continue,
            };
            if let Some(dep) = images
                .iter()
                .position(|image| image.soname == needed || image.name == needed)
            {
                queue.push(dep);
            }
        }
    }
    weak
}

/// Resolve within an explicit namespace and its parent chain.  The dependency
/// walk remains rooted at the consumer, but every candidate must belong to the
/// current namespace closure; parent namespaces are searched only after the
/// local namespace has been exhausted.
pub(crate) fn lookup_version_in_namespace(
    images: &[Image],
    namespaces: &[crate::types::Namespace],
    namespace_id: usize,
    source: &Image,
    index: usize,
    name: &[u8],
) -> Option<(u64, Option<ImageId>)> {
    let mut scratch = LookupScratch::new();
    lookup_version_in_namespace_scratch(
        images,
        namespaces,
        namespace_id,
        source,
        index,
        name,
        &mut scratch,
    )
}

pub(crate) fn lookup_version_in_namespace_scratch(
    images: &[Image],
    namespaces: &[crate::types::Namespace],
    namespace_id: usize,
    source: &Image,
    index: usize,
    name: &[u8],
    scratch: &mut LookupScratch,
) -> Option<(u64, Option<ImageId>)> {
    let root = source.id.as_usize();
    let wanted = version_name(source, version_index(source, index));
    let mut current = Some(namespace_id);
    while let Some(ns_id) = current {
        let namespace = namespaces.get(ns_id)?;
        if !scratch.begin(images.len(), root) {
            return None;
        }
        let mut weak = None;
        while let Some(object_id) = scratch.take_next() {
            if !scratch.mark_seen(object_id)
                || !namespace.members.contains(&ImageId(object_id as u32))
            {
                continue;
            }
            if let Some((address, strong)) = lookup_object_version(&images[object_id], name, wanted)
            {
                if strong {
                    return Some((address, Some(images[object_id].id)));
                }
                weak = Some((address, Some(images[object_id].id)));
            }
            for needed in &images[object_id].needed {
                let Some(needed) = str_at(&images[object_id], *needed) else {
                    continue;
                };
                if let Some(dep) = images.iter().position(|image| {
                    namespace.members.contains(&image.id)
                        && (image.soname == needed || image.name == needed)
                }) {
                    scratch.push(dep);
                }
            }
        }
        if weak.is_some() {
            return weak;
        }

        // Traditional ELF references do not encode a provider image. Their
        // compatibility search is still explicit and remains confined to the
        // current namespace; it must never fall through to every manager
        // image as the former lookup_version_in fallback did.
        let mut flat_weak = None;
        for object in images
            .iter()
            .filter(|image| namespace.members.contains(&image.id))
        {
            if let Some((address, strong)) = lookup_object_version(object, name, wanted) {
                if strong {
                    return Some((address, Some(object.id)));
                }
                flat_weak = Some((address, Some(object.id)));
            }
        }
        if flat_weak.is_some() {
            return flat_weak;
        }
        current = namespace.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Sym;

    #[test]
    fn test_elf_hashes_match_known_values() {
        assert_eq!(gnu_hash(b"printf"), 0x156b_2bb8);
        assert_eq!(sysv_hash(b"printf"), 0x0779_05a6);
    }

    /// Verify exported() rejects hidden and internal symbols.
    #[test]
    fn test_exported_visibility() {
        let global_visible = Sym {
            name: 0,
            info: 0x10,
            other: 0,
            shndx: 1,
            value: 0,
            size: 0,
        };
        assert!(exported(&global_visible));
        let weak_visible = Sym {
            name: 0,
            info: 0x20,
            other: 0,
            shndx: 1,
            value: 0,
            size: 0,
        };
        assert!(exported(&weak_visible));
        let hidden = Sym {
            name: 0,
            info: 0x10,
            other: 2,
            shndx: 1,
            value: 0,
            size: 0,
        };
        assert!(!exported(&hidden));
        let undefined = Sym {
            name: 0,
            info: 0x10,
            other: 0,
            shndx: 0,
            value: 0,
            size: 0,
        };
        assert!(!exported(&undefined));
    }

    /// Verify version_index() returns 1 (default) when versym is absent.
    #[test]
    fn test_version_index_no_versym() {
        let mut image = Image {
            id: crate::types::ImageId(0),
            base: 0,
            start: 0,
            end: 0,
            strtab: 0,
            symtab: 0,
            rela: 0,
            relasz: 0,
            relaent: 0,
            relr: 0,
            relrsz: 0,
            relrent: 0,
            jmprel: 0,
            jmprelsz: 0,
            pltgot: 0,
            hash: 0,
            gnu_hash: 0,
            needed: alloc::vec::Vec::new(),
            elf_bytes: None,
            nsyms: 0,
            digest: [0; 32],
            name: alloc::vec::Vec::new(),
            soname: alloc::vec::Vec::new(),
            tls_init: 0,
            tls_filesz: 0,
            tls_memsz: 0,
            tls_align: 0,
            tls_offset: 0,
            init: 0,
            fini: 0,
            init_array: 0,
            init_arraysz: 0,
            fini_array: 0,
            fini_arraysz: 0,
            rpath: alloc::vec::Vec::new(),
            runpath: alloc::vec::Vec::new(),
            flags: 0,
            flags_1: 0,
            relro: 0,
            relrosz: 0,
            versym: 0,
            verdef: 0,
            verdefnum: 0,
            verneed: 0,
            verneednum: 0,
            eh_frame: 0,
            eh_frame_size: 0,
            eh_frame_hdr: 0,
            eh_frame_hdr_size: 0,
            segments: alloc::vec::Vec::new(),
            state: crate::types::LifecycleState::Loaded,
        };
        image.nsyms = 70_000;
        assert_eq!(count(&image), 70_000);
        assert_eq!(version_index(&image, 0), 1);
    }

    /// Verify str_at returns None when strtab is not set.
    #[test]
    fn test_str_at_no_strtab() {
        let image = Image {
            id: crate::types::ImageId(0),
            base: 0,
            start: 0,
            end: 0,
            strtab: 0,
            symtab: 0,
            rela: 0,
            relasz: 0,
            relaent: 0,
            relr: 0,
            relrsz: 0,
            relrent: 0,
            jmprel: 0,
            jmprelsz: 0,
            pltgot: 0,
            hash: 0,
            gnu_hash: 0,
            needed: alloc::vec::Vec::new(),
            elf_bytes: None,
            nsyms: 0,
            digest: [0; 32],
            name: alloc::vec::Vec::new(),
            soname: alloc::vec::Vec::new(),
            tls_init: 0,
            tls_filesz: 0,
            tls_memsz: 0,
            tls_align: 0,
            tls_offset: 0,
            init: 0,
            fini: 0,
            init_array: 0,
            init_arraysz: 0,
            fini_array: 0,
            fini_arraysz: 0,
            rpath: alloc::vec::Vec::new(),
            runpath: alloc::vec::Vec::new(),
            flags: 0,
            flags_1: 0,
            relro: 0,
            relrosz: 0,
            versym: 0,
            verdef: 0,
            verdefnum: 0,
            verneed: 0,
            verneednum: 0,
            eh_frame: 0,
            eh_frame_size: 0,
            eh_frame_hdr: 0,
            eh_frame_hdr_size: 0,
            segments: alloc::vec::Vec::new(),
            state: crate::types::LifecycleState::Loaded,
        };
        assert!(str_at(&image, 0).is_none());
    }

    /// Verify resolve dispatches to global lookup when scope is Global.
    #[test]
    fn test_resolve_global_empty() {
        let images: alloc::vec::Vec<Image> = alloc::vec::Vec::new();
        assert!(resolve(&images, SymbolScope::Global, b"nonexistent", None).is_none());
    }

    /// Verify resolve dispatches to local lookup when scope is Local.
    #[test]
    fn test_resolve_local_empty() {
        let images: alloc::vec::Vec<Image> = alloc::vec::Vec::new();
        assert!(resolve(&images, SymbolScope::Local, b"nonexistent", Some(0)).is_none());
    }
}

/// Resolve a TLS symbol to `(module_id, module_tls_offset, symbol_offset)`.
/// The module ID feeds `R_X86_64_DTPMOD64` (and `__tls_get_addr`); the module
/// offset feeds `R_X86_64_TPOFF64`.
pub(crate) fn tls_location(images: &[Image], name: &[u8]) -> Option<(u64, i64, u64)> {
    let mut weak = None;
    for object in images {
        for index in 0..count(object) {
            let symbol = symbol_at(object, index)?;
            if !exported(&symbol)
                || symbol.info & 0x0f != STT_TLS
                || !str_at(object, symbol.name as u64).map_or(false, |candidate| candidate == name)
            {
                continue;
            }
            let location = (object.id.as_u64(), object.tls_offset, symbol.value);
            if symbol.info >> 4 == STB_GLOBAL {
                return Some(location);
            }
            weak = Some(location);
        }
    }
    weak
}

pub(crate) fn tls_location_in(
    images: &[Image],
    source: &Image,
    name: &[u8],
) -> Option<(u64, i64, u64, Option<ImageId>)> {
    let root = source.id.as_usize();
    if root >= images.len() {
        return tls_location(images, name)
            .map(|(module, offset, value)| (module, offset, value, None));
    }
    let mut queue = alloc::vec![root];
    let mut seen = alloc::vec![false; images.len()];
    let mut head = 0;
    while head < queue.len() {
        let index = queue[head];
        head += 1;
        if seen[index] {
            continue;
        }
        seen[index] = true;
        let object = &images[index];
        for symbol_index in 0..count(object) {
            let symbol = symbol_at(object, symbol_index)?;
            if exported(&symbol)
                && symbol.info & 0x0f == STT_TLS
                && str_at(object, symbol.name as u64).map_or(false, |candidate| candidate == name)
            {
                return Some((
                    object.id.as_u64(),
                    object.tls_offset,
                    symbol.value,
                    Some(object.id),
                ));
            }
        }
        for needed in &object.needed {
            let Some(needed) = str_at(object, *needed) else {
                continue;
            };
            if let Some(dep) = images
                .iter()
                .position(|image| image.soname == needed || image.name == needed)
            {
                queue.push(dep);
            }
        }
    }
    tls_location(images, name).map(|(module, offset, value)| (module, offset, value, None))
}

/// Unified symbol resolution dispatching on `SymbolScope`.
///
/// - `Global` — search the full link map (all loaded images).
/// - `Local` — search only the caller image's dependency closure.  When
///   `caller` is `None`, falls back to a global search.
pub(crate) fn resolve(
    images: &[Image],
    scope: SymbolScope,
    name: &[u8],
    caller: Option<usize>,
) -> Option<u64> {
    match scope {
        SymbolScope::Global => lookup(images, name),
        SymbolScope::Local => match caller {
            Some(index) => lookup_in(images, index, name),
            None => lookup(images, name),
        },
    }
}
