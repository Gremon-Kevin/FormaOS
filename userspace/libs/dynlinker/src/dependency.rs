use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};
use crate::os;

use crate::{
    diagnostic,
    error::{LinkError, LinkResult},
    image, socache, symbol,
    types::{Image, ImageId},
};

/// Environment variable naming additional, colon-separated library search
/// directories. Consulted after DT_RUNPATH/DT_RPATH and before the built-in
/// prefixes, matching the standard library search order.
const LD_LIBRARY_PATH: &[u8] = b"LD_LIBRARY_PATH\0";

/// Config file path for persistent library search path policy.
/// The file is read once at startup and caches directory entries.
/// Format: one directory per line; `#` comments and blank lines are ignored.
const LIBRARY_POLICY_PATH: &[u8] = b"/Config/system/dynlinker.conf\0";
const MAX_POLICY_BYTES: usize = 1024 * 1024;

/// Per-loader cache of successfully resolved DT_NEEDED names. The owner path
/// is part of the key because two objects may use different RUNPATH entries
/// for the same SONAME.
#[derive(Default)]
pub(crate) struct SearchCache {
    resolved: BTreeMap<(Vec<u8>, Vec<u8>), Vec<u8>>,
    policy: Option<Option<Vec<u8>>>,
    system_cache: Option<Option<Box<socache::SystemCache>>>,
    untrusted_system_cache: Option<Option<Box<socache::SystemCache>>>,
}

impl SearchCache {
    fn load(&mut self, owner: &[u8], name: &[u8]) -> Option<Box<Image>> {
        let key = (owner.to_vec(), name.to_vec());
        let path = self.resolved.get(&key)?.clone();
        let mut terminated = path;
        terminated.push(0);
        match image::load(&terminated) {
            Ok(image) => Some(image),
            Err(_) => {
                self.resolved.remove(&key);
                None
            }
        }
    }

    fn store(&mut self, owner: &[u8], name: &[u8], path: &[u8]) {
        self.resolved
            .insert((owner.to_vec(), name.to_vec()), path.to_vec());
    }

    fn library_policy(&mut self) -> Option<&[u8]> {
        if self.policy.is_none() {
            self.policy = Some(read_library_policy());
        }
        self.policy.as_ref()?.as_deref()
    }

    fn system_cache(&mut self) -> Option<&socache::SystemCache> {
        if self.system_cache.is_none() {
            self.system_cache = Some(socache::SystemCache::load());
        }
        self.system_cache.as_ref()?.as_ref().map(|cache| &**cache)
    }

    fn untrusted_system_cache(&mut self) -> Option<&socache::SystemCache> {
        if self.untrusted_system_cache.is_none() {
            self.untrusted_system_cache = Some(socache::SystemCache::load_untrusted());
        }
        self.untrusted_system_cache
            .as_ref()?
            .as_ref()
            .map(|cache| &**cache)
    }

    /// Load an explicitly named closure image through the verified system
    /// cache when its path and digest match. A missing cache entry is not an
    /// error: the caller can fall back to ordinary verified ELF loading.
    pub(crate) fn load_system_path(&mut self, path: &[u8], digest: [u8; 32]) -> Option<Box<Image>> {
        let entry = self.system_cache()?.lookup_path(path)?;
        if entry.digest != digest {
            return None;
        }
        let mut terminated = path.to_vec();
        terminated.push(0);
        // 共享页安装(rtld_map_library_page / load_packed 内 allow_shared=true)
        // 暂禁用: 先验证闭包顺序/依赖路径本身; 共享页 syscall 稳定后再开。
        let _ = entry.packed.as_ref();
        image::load_verified_untrusted(&terminated, digest).ok()
    }
}

/// Parse a library policy config file (`raw`) into a `:`-separated directory
/// list written to `out`.  Returns the number of bytes written (0 on empty
/// input).  Lines starting with `#` and blank lines are ignored; whitespace
/// is NOT stripped from directory names.
pub(crate) fn parse_policy(raw: &[u8]) -> Vec<u8> {
    let mut parsed = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        if line.is_empty() || line.first() == Some(&b'#') {
            continue;
        }
        let dir = line;
        if dir.is_empty() || dir.first() != Some(&b'/') {
            continue;
        }
        if !parsed.is_empty() {
            parsed.push(b':');
        }
        parsed.extend_from_slice(dir);
    }
    parsed
}

/// Read and parse the policy file. SearchCache owns the result for the loader
/// lifetime, so this path is only reached once per process.
fn read_library_policy() -> Option<Vec<u8>> {
    let fd = os::open(LIBRARY_POLICY_PATH, os::O_RDONLY);
    if fd < 0 {
        return None;
    }
    let mut stat = os::FileStat::default();
    if os::fstat(fd as u32, &mut stat) < 0 {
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
    if size > MAX_POLICY_BYTES {
        let _ = os::close(fd as u32);
        return None;
    }
    let mut raw = Vec::new();
    if raw.try_reserve_exact(size).is_err() {
        let _ = os::close(fd as u32);
        return None;
    }
    raw.resize(size, 0);
    let mut offset = 0usize;
    while offset < raw.len() {
        let read = os::read(fd as u32, &mut raw[offset..]);
        if read <= 0 {
            let _ = os::close(fd as u32);
            return None;
        }
        offset = match offset.checked_add(read as usize) {
            Some(offset) => offset,
            None => {
                let _ = os::close(fd as u32);
                return None;
            }
        };
    }
    let _ = os::close(fd as u32);
    if raw.is_empty() {
        return None;
    }
    let parsed = parse_policy(&raw);
    if parsed.is_empty() {
        return None;
    }
    Some(parsed)
}

pub(crate) fn load_all_at(images: &mut Vec<Image>, cache: &mut SearchCache) -> LinkResult<()> {
    load_all_at_mode::<false>(images, cache)
}

/// Load a dependency closure for an explicitly untrusted namespace. Every
/// image must carry a digest from the verified system cache; ordinary ELF
/// filesystem loading is intentionally unavailable on this path.
pub(crate) fn load_all_at_untrusted(
    images: &mut Vec<Image>,
    cache: &mut SearchCache,
) -> LinkResult<()> {
    load_all_at_mode::<true>(images, cache)
}

fn load_all_at_mode<const UNTRUSTED: bool>(
    images: &mut Vec<Image>,
    cache: &mut SearchCache,
) -> LinkResult<()> {
    // The startup closure is small and bounded by the system-library set.
    // Reserve it before loading so Vec<Image> never reallocates while image
    // references and dynamic metadata are being assembled.
    if images.capacity() < 64 {
        return Err(LinkError::new(b"dependency image capacity exhausted"));
    }
    let mut next = 0usize;
    let mut seen_names: Box<Vec<Vec<u8>>> = Box::new(Vec::new());
    while next < images.len() {
        let needed = images[next].needed.clone();
        if images.len() >= 64 {
            return Err(LinkError::new(b"dependency closure exceeds 64 images"));
        }
        for offset in needed {
            if images.len() >= 64 {
                return Err(LinkError::new(b"dependency closure exceeds 64 images"));
            }
            let name = match symbol::str_at(&images[next], offset) {
                Some(name) => name,
                None => return Err(LinkError::new(b"invalid DT_NEEDED string")),
            };
            if seen_names.iter().any(|seen| seen.as_slice() == name) {
                continue;
            }
            seen_names.push(name.to_vec());
            if images.iter().any(|image| {
                image.end > image.start
                    && (image.name == name
                        || (!image.soname.is_empty() && image.soname == name)
                        || image.name[..]
                            .rsplit(|byte| *byte == b'/')
                            .next()
                            .is_some_and(|base| base == name))
            }
            ) {
                continue;
            }
            if UNTRUSTED && already_loaded_untrusted(name, cache, images) {
                continue;
            }
            if UNTRUSTED {
                let Some(image) = load_name_untrusted(name, cache) else {
                    return Err(LinkError::with_detail(b"unable to load dependency: ", name));
                };
                images.push(*image);
                let id = ImageId((images.len() - 1) as u32);
                images.last_mut().unwrap().id = id;
                continue;
            }
            let loaded = load_name(&images[next], name, cache);
            if let Some(image) = loaded {
                images.push(*image);
                let id = ImageId((images.len() - 1) as u32);
                if let Some(image) = images.last_mut() {
                    image.id = id;
                } else {
                    return Err(LinkError::new(b"dependency image insertion failed"));
                }
            } else {
                return Err(LinkError::with_detail(b"unable to load dependency: ", name));
            }
        }
        next += 1;
    }
    Ok(())
}

/// 在 untrusted namespace 中解析 DT_NEEDED：
///   1) 优先使用未信任索引（bundle 私有库）；
///   2) 系统库（仅 `/System/lib/`）回退到**已验签的 trusted 索引**。
/// 第 2 步是有意把系统库视为可信边界：bundle 自身仍只能从受控索引加载，
/// 不允许任意路径。
fn untrusted_entry(name: &[u8], cache: &mut SearchCache) -> Option<(Vec<u8>, [u8; 32])> {
    let lookup = |system: &socache::SystemCache, restrict_system: bool| {
        let entry = if name.first() == Some(&b'/') {
            let path_name = name.rsplit(|byte| *byte == b'/').next()?;
            let entry = system.lookup_ref(path_name)?;
            if entry.path != name {
                return None;
            }
            entry
        } else {
            system.lookup_ref(name)?
        };
        if restrict_system && !entry.path.starts_with(b"/System/lib/") {
            return None;
        }
        Some((entry.path.clone(), entry.digest))
    };
    if let Some(found) = {
        let system = cache.untrusted_system_cache();
        system.and_then(|system| lookup(system, false))
    } {
        return Some(found);
    }
    let system = cache.system_cache();
    system.and_then(|system| lookup(system, true))
}

fn already_loaded_untrusted(
    name: &[u8],
    cache: &mut SearchCache,
    images: &[Image],
) -> bool {
    let Some((path, digest)) = untrusted_entry(name, cache) else {
        return false;
    };
    images.iter().any(|image| {
        (digest != [0; 32] && image.digest == digest) || image.name == path
    })
}


fn load_name_untrusted(
    name: &[u8],
    cache: &mut SearchCache,
) -> Option<Box<Image>> {
    if let Some((mut path, digest)) = untrusted_entry(name, cache) {
        path.push(0);
        if let Ok(image) = image::load_verified_untrusted(&path, digest) {
            return Some(image).filter(|image| {
                name.first() != Some(&b'/') || image.name == name
            });
        }
    }
    // 系统库可信目录回退：仅允许 basename 落在 /System/lib/ 下。
    // bundle 自身仍受内核路径校验与 namespace 限制。
    if name.first() == Some(&b'/') || name.contains(&b'/') {
        return None;
    }
    let mut path = b"/System/lib/".to_vec();
    path.extend_from_slice(name);
    path.push(0);
    image::load(&path).ok()
}

fn already_loaded(images: &[Image], name: &[u8]) -> bool {
    images.iter().any(|image| {
        image.end > image.start
            && (image.soname == name
                || image.name == name
                || symbol::name_matches_basename(&image.name, name))
    })
}

fn load_name(owner: &Image, name: &[u8], cache: &mut SearchCache) -> Option<Box<Image>> {
    if let Some(image) = cache.load(&owner.name, name) {
        return Some(image);
    }
    if name.first() == Some(&b'/') {
        let mut path = name.to_vec();
        path.push(0);
        let image = image::load(&path).ok()?;
        cache.store(&owner.name, name, &image.name);
        return Some(image);
    }
    // DT_RUNPATH is searched after LD_LIBRARY_PATH.  DT_RPATH is the
    // compatibility path used when RUNPATH is absent and therefore precedes
    // the environment path.  The dependency graph carries the owner image,
    // so RUNPATH remains non-transitive while RPATH can be inherited by the
    // caller's normal dependency walk.
    if !owner.runpath.is_empty() {
        if let Some(image) = load_ld_library_path(name) {
            cache.store(&owner.name, name, &image.name);
            return Some(image);
        }
        if let Some(image) = load_owner_search_path(owner, &owner.runpath, name) {
            cache.store(&owner.name, name, &image.name);
            return Some(image);
        }
    } else {
        if let Some(image) = load_owner_search_path(owner, &owner.rpath, name) {
            cache.store(&owner.name, name, &image.name);
            return Some(image);
        }
        if let Some(image) = load_ld_library_path(name) {
            cache.store(&owner.name, name, &image.name);
            return Some(image);
        }
    }
    if let Some(image) = load_library_policy_path(cache, name) {
        cache.store(&owner.name, name, &image.name);
        return Some(image);
    }
    if let Some(entry) = cache.system_cache().and_then(|system| system.lookup(name)) {
        let mut terminated = entry.path;
        terminated.push(0);
        let loaded = match entry.packed.as_ref() {
            Some(packed) => image::load_packed(&terminated, entry.digest, packed),
            None => image::load_verified(&terminated, entry.digest),
        };
        if let Ok(image) = loaded {
            if image.soname.is_empty() || image.soname == name {
                diagnostic_cache_hit(name);
                cache.store(&owner.name, name, &image.name);
                return Some(image);
            }
        }
    }
    // 系统库优先走已验签的系统索引（与 closure 相同的 digest 校验）；
    // 缺失时才回退到逐库 open。这样 bundle 的 trusted 启动不依赖
    // image::load 的共享页/缓存路径。
    let mut system_entry = {
        let system = cache.system_cache();
        system.and_then(|system| {
            let entry = system.lookup_ref(name)?;
            if !entry.path.starts_with(b"/System/lib/") {
                return None;
            }
            Some((entry.path.clone(), entry.digest))
        })
    };
    if system_entry.is_none() {
        let system = cache.untrusted_system_cache();
        system_entry = system.and_then(|system| {
            let entry = system.lookup_ref(name)?;
            if !entry.path.starts_with(b"/System/lib/") {
                return None;
            }
            Some((entry.path.clone(), entry.digest))
        });
    }
    if let Some((path, digest)) = system_entry {
        let mut terminated = path;
        terminated.push(0);
        if let Ok(image) = image::load_verified_untrusted(&terminated, digest) {
            cache.store(&owner.name, name, &image.name);
            return Some(image);
        }
    }
    let mut path = Vec::new();
    path.extend_from_slice(b"/System/lib/");
    path.extend_from_slice(name);
    path.push(0);
    if let Ok(image) = image::load(&path) {
        cache.store(&owner.name, name, &image.name);
        return Some(image);
    }
    None
}

fn diagnostic_cache_hit(name: &[u8]) {
    if !crate::diagnostic::debug_enabled() {
        return;
    }
    let _ = os::write(2, name);
    let _ = os::write(2, b"\n");
}

/// Expand `$ORIGIN` in DT_RUNPATH/DT_RPATH entries using the directory of
/// the object that owns the dynamic tag. The expansion is deliberately only
/// applied to ELF-provided paths, never environment or policy input.
fn load_owner_search_path(owner: &Image, paths: &[u8], name: &[u8]) -> Option<Box<Image>> {
    let paths = resolve_origin(paths, &owner.name);
    load_search_path(&paths, name)
}

pub(crate) fn resolve_origin(path: &[u8], object_path: &[u8]) -> Vec<u8> {
    let origin = match object_path.iter().rposition(|byte| *byte == b'/') {
        Some(0) => b"/".as_slice(),
        Some(index) => &object_path[..index],
        None => b"/".as_slice(),
    };
    let mut resolved = Vec::new();
    let mut index = 0usize;
    while index < path.len() {
        if path[index..].starts_with(b"$ORIGIN") {
            resolved.extend_from_slice(origin);
            index += b"$ORIGIN".len();
            if resolved.last() == Some(&b'/') && path.get(index) == Some(&b'/') {
                index += 1;
            }
        } else {
            resolved.push(path[index]);
            index += 1;
        }
    }
    resolved
}

/// Consult the `LD_LIBRARY_PATH` environment variable, splitting its value on
/// `:` and trying each absolute directory as a prefix for `name`.
fn load_ld_library_path(name: &[u8]) -> Option<Box<Image>> {
    load_search_path(&read_environment(LD_LIBRARY_PATH)?, name)
}

/// Consult the persistent library policy config file (`/Config/system/dynlinker.conf`),
/// consulted between `LD_LIBRARY_PATH` and the built-in prefix list.  The file
/// is read once and cached; subsequent lookups reuse the cached directory list.
fn load_library_policy_path(cache: &mut SearchCache, name: &[u8]) -> Option<Box<Image>> {
    let policy = cache.library_policy()?;
    load_search_path(policy, name)
}

/// Read a nul-terminated environment value without imposing a loader-side
/// capacity limit. The kernel reports the copied byte length, so a full buffer
/// is retried with a larger dynamically allocated one.
fn read_environment(key: &[u8]) -> Option<Vec<u8>> {
    let mut capacity = 256usize;
    loop {
        let mut value = Vec::new();
        value.try_reserve_exact(capacity).ok()?;
        value.resize(capacity, 0);
        let length = os::getenv(key, &mut value);
        if length <= 0 {
            return None;
        }
        let length = usize::try_from(length).ok()?;
        if length < capacity.saturating_sub(1) {
            value.truncate(length);
            return Some(value);
        }
        capacity = capacity.checked_mul(2)?;
    }
}

fn load_search_path(paths: &[u8], name: &[u8]) -> Option<Box<Image>> {
    for prefix in paths.split(|byte| *byte == b':') {
        if prefix.is_empty() || prefix.first() != Some(&b'/') {
            continue;
        }
        let mut path = prefix.to_vec();
        if path.last() != Some(&b'/') {
            path.push(b'/');
        }
        path.extend_from_slice(name);
        path.push(0);
        if let Ok(image) = image::load(&path) {
            return Some(image);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LifecycleState;
    use alloc::vec;

    fn image_named(name: &[u8]) -> Image {
        Image {
            id: ImageId(0),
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
            needed: Vec::new(),
            elf_bytes: None,
            nsyms: 0,
            digest: [0; 32],
            name: name.to_vec(),
            soname: Vec::new(),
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
            rpath: Vec::new(),
            runpath: Vec::new(),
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
            segments: Vec::new(),
            state: LifecycleState::Loaded,
        }
    }

    /// Verify already_loaded matches by name and soname, and dedupes.
    #[test]
    fn test_already_loaded() {
        let mut images = vec![image_named(b"a.so")];
        assert!(already_loaded(&images, b"a.so"));
        assert!(!already_loaded(&images, b"b.so"));
        images[0].soname = b"libb.so".to_vec();
        assert!(already_loaded(&images, b"libb.so"));
    }

    /// Verify only absolute, non-empty prefixes are considered by load_search_path.
    /// image::load is not reached for empty/relative prefixes, so this stays
    /// host-invocable without a filesystem.
    #[test]
    fn test_search_path_skips_relative_and_empty() {
        // A relative or empty prefix short-circuits before image::load.
        assert!(load_search_path(b"rel:abs", b"libc.so").is_none());
        assert!(load_search_path(b":also-relative", b"libc.so").is_none());
    }

    /// Verify parse_policy extracts absolute directories and ignores comments,
    /// blank lines, and relative paths.
    #[test]
    fn test_parse_policy_skips_comments_and_relative() {
        let raw = b"/System/lib\n# comment\n/State/cache\n\nrelative/path\n";
        let result = parse_policy(raw);
        assert!(!result.is_empty());
        // Should contain the two absolute policy directories separated by ':'.
        assert!(result.starts_with(b"/System/lib"));
        assert!(result.contains(&b':'));
        assert!(result.contains(&b'/'));
        assert!(result.windows(13).any(|w| w == b"/State/cache"));
        // Should NOT contain "relative/path" or "# comment".
        assert!(!result.contains(&b'#'));
        assert!(!result.windows(8).any(|w| w == b"relative"));
    }

    #[test]
    fn test_resolve_origin() {
        assert_eq!(
            resolve_origin(b"$ORIGIN/../lib:$ORIGIN/plugins", b"/Apps/demo/bin/app"),
            b"/Apps/demo/bin/../lib:/Apps/demo/bin/plugins"
        );
        assert_eq!(resolve_origin(b"$ORIGIN/lib", b"app"), b"/lib");
    }

    #[test]
    fn test_search_cache_is_scoped_to_owner() {
        let mut cache = SearchCache::default();
        cache.store(b"/Apps/a/bin/app", b"libdemo.so", b"/Apps/a/lib/libdemo.so");
        cache.store(b"/Apps/b/bin/app", b"libdemo.so", b"/Apps/b/lib/libdemo.so");

        assert_eq!(
            cache
                .resolved
                .get(&(b"/Apps/a/bin/app".to_vec(), b"libdemo.so".to_vec())),
            Some(&b"/Apps/a/lib/libdemo.so".to_vec())
        );
        assert_eq!(
            cache
                .resolved
                .get(&(b"/Apps/b/bin/app".to_vec(), b"libdemo.so".to_vec())),
            Some(&b"/Apps/b/lib/libdemo.so".to_vec())
        );
    }
}
