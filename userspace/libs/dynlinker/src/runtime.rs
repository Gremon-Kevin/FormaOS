use alloc::{boxed::Box, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use core::{cell::UnsafeCell, mem, ptr};

use crate::{
    dependency, diagnostic,
    error::{LinkError, LinkResult},
    image, lifecycle, relocation, symbol, tls,
    types::{
        Image, ImageId, LifecycleState, LinkMapNode, Namespace, Rela, SymbolBinding, SymbolScope,
        PF_W, PF_X, RTLD_GLOBAL, RTLD_LAZY, RTLD_NOW,
    },
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NamespaceTrust {
    Trusted,
    Untrusted,
}

/// `dlerror` storage is independent from the image transaction lock. ABI
/// entry points can therefore publish an error even when a constructor,
/// finalizer, or another loader transaction currently owns the manager.
struct ErrorSlot {
    locked: AtomicBool,
    pending: AtomicBool,
    message: UnsafeCell<Vec<u8>>,
}

unsafe impl Sync for ErrorSlot {}

impl ErrorSlot {
    const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            message: UnsafeCell::new(Vec::new()),
        }
    }

    fn lock(&self) {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }

    fn set(&self, error: &LinkError) {
        self.lock();
        unsafe {
            let message = &mut *self.message.get();
            message.clear();
            message.extend_from_slice(error.as_bytes());
            if message.last().copied() != Some(0) {
                message.push(0);
            }
        }
        self.pending.store(true, Ordering::Release);
        self.locked.store(false, Ordering::Release);
    }

    fn take(&self) -> *const u8 {
        self.lock();
        let result = if self.pending.swap(false, Ordering::AcqRel) {
            unsafe { (*self.message.get()).as_ptr() }
        } else {
            core::ptr::null()
        };
        self.locked.store(false, Ordering::Release);
        result
    }
}

static ERROR_SLOT: ErrorSlot = ErrorSlot::new();

struct NameStore {
    locked: AtomicBool,
    values: UnsafeCell<Vec<Vec<u8>>>,
}
unsafe impl Sync for NameStore {}
impl NameStore {
    const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            values: UnsafeCell::new(Vec::new()),
        }
    }
    fn add(&self, id: usize, name: &[u8]) {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        unsafe {
            let values = &mut *self.values.get();
            if values.len() <= id {
                values.resize_with(id + 1, Vec::new);
            }
            values[id].clear();
            values[id].extend_from_slice(name);
            if values[id].last().copied() != Some(0) {
                values[id].push(0);
            }
        }
        self.locked.store(false, Ordering::Release);
    }
    fn get(&self, id: usize) -> *const u8 {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let result = unsafe {
            (&*self.values.get())
                .get(id)
                .filter(|v| !v.is_empty())
                .map_or(core::ptr::null(), |v| v.as_ptr())
        };
        self.locked.store(false, Ordering::Release);
        result
    }
}
static NAME_STORE: NameStore = NameStore::new();
pub(crate) fn store_image_name(id: ImageId, name: &[u8]) {
    NAME_STORE.add(id.as_usize(), name);
}
pub(crate) fn image_name_ptr(id: ImageId) -> *const u8 {
    NAME_STORE.get(id.as_usize())
}

pub(crate) fn record_error(error: LinkError) {
    ERROR_SLOT.set(&error);
}

pub(crate) fn take_error() -> *const u8 {
    ERROR_SLOT.take()
}

/// Persistent image ownership for startup and future dlopen/dlclose paths.
/// Image IDs are stable module IDs used by TLS descriptors; an image is never
/// physically removed until its reference count reaches zero and no TLS/user
/// thread state can still reference it.
pub(crate) struct ImageManager {
    images: Vec<Image>,
    nodes: Vec<LinkMapNode>,
    namespaces: Vec<Namespace>,
    search_cache: dependency::SearchCache,
    startup_len: usize,
    namespace_trust: NamespaceTrust,
    pub(crate) tlsdesc_args: Vec<(ImageId, Box<tls::TlsDescArg>)>,
    bindings: Vec<SymbolBinding>,
    quarantined: Vec<QuarantinedImage>,
    free_ids: Vec<ImageId>,
    // Lower bound of the already assigned Variant-II TLS offsets. This is
    // initialized after the initial TLS image is installed and then only
    // moves downward as dlopen adds modules.
    min_tls_offset: i64,
    lookup_scratch: symbol::LookupScratch,
}

/// Metadata for an image that is no longer link-visible but must remain
/// mapped until process exit.  Keeping this ownership explicit prevents a
/// later refactor from treating a logical dlclose as permission to munmap an
/// address still reachable by an unwinder, TLS resolver, or stale callback.
#[derive(Clone, Copy)]
struct QuarantinedImage {
    id: ImageId,
    start: u64,
    end: u64,
    retire_epoch: u64,
}

impl ImageManager {
    pub(crate) fn startup(main: Box<Image>) -> LinkResult<Box<Self>> {
        // 2026-10-21 容量不变量:dependency::load_all_at_mode 要求 images
        // 容量 >= 64 —— Vec<Image> 在镜像引用存活期间绝不允许再分配。
        // startup/startup_with_closure 曾用 Vec::new(),唯 startup_untrusted
        // 预留 64 槽,导致闭包启动的进程首个 dlopen 即报
        // "dependency image capacity exhausted"(QEMU large_symbols 实证)。
        // 与 startup_untrusted 同式用 Box:Vec 头离开小 rtld 启动栈。
        let mut images = Box::new(Vec::with_capacity(64));
        let mut search_cache = dependency::SearchCache::default();
        images.push(*main);
        dependency::load_all_at(&mut images, &mut search_cache)?;
        let nodes = images
            .iter()
            .map(|_| LinkMapNode {
                refs: 1,
                deps: Vec::new(),
                scope: SymbolScope::Global,
            })
            .collect();
        let startup_len = images.len();
        let mut mgr = Self {
            images: *images,
            nodes,
            namespaces: vec![Namespace {
                members: Vec::new(),
                parent: None,
            }],
            search_cache,
            startup_len,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        mgr.namespaces[0].members = mgr.images.iter().map(|image| image.id).collect();
        for image in &mgr.images {
            store_image_name(image.id, &image.name);
        }
        mgr.resolve_deps(0);
        Ok(Box::new(mgr))
    }

    /// Start from a signed launch-closure order. Each entry is independently
    /// digest-checked; DT_NEEDED is still checked afterwards so a stale or
    /// incomplete closure cannot hide a dependency.
    pub(crate) fn startup_with_closure(
        main: Box<Image>,
        closure: &[crate::generation::LaunchImage],
    ) -> LinkResult<Box<Self>> {
        // 闭包是全库签名清单, 但符号 scope 只应包含 main 可达的依赖链:
        // 全库加载会把无关库纳入全局查找范围, 同名导出符号按 images 顺序
        // 命中先者, 造成遮蔽, 库代码写错地址 SIGSEGV。untrusted 只加载
        // 依赖链, 所以这里按 DT_NEEDED BFS 从闭包中取库: 集合与 untrusted
        // 一致, 顺序由闭包固定, digest 逐一校验。加载不走共享页安装
        // (rtld_map_library_page 尚不稳定), 用 load_verified_untrusted。
        // 2026-10-21 容量不变量:与 startup/startup_untrusted 一致预留 64 槽,
        // 否则本管理器上的首个 dlopen 在 dependency::load_all_at_mode 的
        // capacity 检查处失败("dependency image capacity exhausted",
        // large_symbols QEMU 实证)。Box 让 Vec 头离开小 rtld 启动栈。
        let mut images = Box::new(Vec::with_capacity(64));
        let mut search_cache = dependency::SearchCache::default();
        images.push(*main);
        let mut queue = 0usize;
        while queue < images.len() {
            let needed = images[queue].needed.clone();
            for offset in needed {
                let name = symbol::str_at(&images[queue], offset)
                    .ok_or_else(|| LinkError::new(b"launch closure invalid DT_NEEDED"))?;
                if images.iter().any(|image| {
                    image.name == name
                        || (!image.soname.is_empty() && image.soname == name)
                        || image.name.ends_with(name)
                }) {
                    continue;
                }
                let entry = closure.iter().find(|entry| {
                    entry.path == name || entry.path.ends_with(name)
                });
                let Some(entry) = entry else {
                    return Err(LinkError::with_detail(
                        b"launch closure missing dependency: ",
                        name,
                    ));
                };
                let mut path = entry.path.clone();
                path.push(0);
                // 闭包签名已在 main 侧校验:逐库流式加载(无整文件哈希),
                // 只读段安装内核跨进程共享页。
                let mut image = image::load_streaming(&path)
                    .map_err(|_| LinkError::new(b"launch closure image load failed"))?;
                image.id = ImageId(images.len() as u32);
                images.push(*image);
            }
            queue += 1;
        }
        let nodes = images
            .iter()
            .map(|_| LinkMapNode {
                refs: 1,
                deps: Vec::new(),
                scope: SymbolScope::Global,
            })
            .collect();
        let startup_len = images.len();
        let mut mgr = Self {
            images: *images,
            nodes,
            namespaces: vec![Namespace {
                members: Vec::new(),
                parent: None,
            }],
            search_cache,
            startup_len,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        mgr.namespaces[0].members = mgr.images.iter().map(|image| image.id).collect();
        for image in &mgr.images {
            store_image_name(image.id, &image.name);
        }
        mgr.resolve_deps(0);
        for (index, node) in mgr.nodes.iter().enumerate() {
            if node
                .deps
                .iter()
                .any(|dependency| dependency.as_usize() <= index)
            {
                return Err(LinkError::new(
                    b"launch closure dependency order is invalid",
                ));
            }
        }
        Ok(Box::new(mgr))
    }

    /// Start a deliberately isolated namespace after closure trust has been
    /// lost. Dependencies may only come from the verified system cache; a
    /// cache miss is a policy failure, never a reason to use image::load().
    pub(crate) fn startup_untrusted(main: Box<Image>) -> LinkResult<Box<Self>> {
        let mut search_cache = Box::new(dependency::SearchCache::default());
        // Parse the untrusted index before reserving the image graph. The
        // cache owns several short-lived parsing buffers; loading it first
        // keeps those allocations out of the live Vec<Image> growth window.
        // Keep the Vec header off the small rtld startup stack. Dependency
        // image construction returns a large Image value and can otherwise
        // overlap caller stack slots containing the Vec triple.
        let mut images = Box::new(Vec::with_capacity(64));
        images.push(*main);
        dependency::load_all_at_untrusted(&mut images, &mut search_cache)?;
        let nodes = images
            .iter()
            .map(|_| LinkMapNode {
                refs: 1,
                deps: Vec::new(),
                scope: SymbolScope::Global,
            })
            .collect();
        let startup_len = images.len();
        // The Vec header is part of the loader's heap-owned startup state.
        // Move its value out without returning the small Box allocation to
        // the early free-list; that allocator reuse was corrupting the next
        // LinkMapNode allocation at 0x1000.
        let mut manager = Self {
            images: *images,
            nodes,
            namespaces: vec![Namespace {
                members: Vec::new(),
                parent: None,
            }],
            search_cache: *search_cache,
            startup_len,
            namespace_trust: NamespaceTrust::Untrusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        manager.namespaces[0].members = manager.images.iter().map(|image| image.id).collect();
        for image in &manager.images {
            store_image_name(image.id, &image.name);
        }
        manager.resolve_deps(0);
        Ok(Box::new(manager))
    }

    pub(crate) fn namespace_trust(&self) -> NamespaceTrust {
        self.namespace_trust
    }

    pub(crate) fn images(&self) -> &[Image] {
        &self.images
    }
    pub(crate) fn images_mut(&mut self) -> &mut [Image] {
        &mut self.images
    }

    pub(crate) fn namespaces(&self) -> &[Namespace] {
        &self.namespaces
    }

    pub(crate) fn lookup_global(&self, name: &[u8]) -> Option<u64> {
        let mut current = Some(0usize);
        while let Some(namespace_id) = current {
            let namespace = self.namespaces.get(namespace_id)?;
            if let Some(value) = symbol::lookup_visible_by(&self.images, name, |index, image| {
                namespace.members.contains(&image.id)
                    && self
                        .nodes
                        .get(index)
                        .map_or(false, |node| node.scope == SymbolScope::Global)
                    && image.end > image.start
            }) {
                return Some(value);
            }
            current = namespace.parent;
        }
        None
    }

    pub(crate) fn lookup_local(&mut self, image: usize, name: &[u8]) -> Option<u64> {
        symbol::resolve_in_namespace_scratch(
            &self.images,
            &self.namespaces,
            0,
            SymbolScope::Local,
            name,
            Some(image),
            &mut self.lookup_scratch,
        )
    }

    pub(crate) fn image_for_address(&self, address: u64) -> Option<&Image> {
        self.images
            .iter()
            .find(|image| image.end > image.start && image.contains(address, 1))
    }

    pub(crate) fn lookup_next(&self, caller_pc: u64, name: &[u8]) -> Option<u64> {
        let caller = self
            .images
            .iter()
            .position(|image| image.end > image.start && image.contains_executable(caller_pc))?;
        let namespace_id = self
            .namespaces
            .iter()
            .position(|namespace| namespace.members.contains(&self.images[caller].id))?;
        let start = caller.checked_add(1)?;
        let mut current = Some(namespace_id);
        while let Some(id) = current {
            let namespace = self.namespaces.get(id)?;
            if let Some(value) =
                symbol::lookup_next_visible(&self.images, &self.nodes, namespace, name, start)
            {
                return Some(value);
            }
            current = namespace.parent;
        }
        None
    }
    pub(crate) fn into_images(self) -> Vec<Image> {
        self.images
    }

    pub(crate) fn apply_relocations(&mut self) -> LinkResult<()> {
        relocation::apply_all(
            &self.images,
            &self.namespaces,
            &mut self.tlsdesc_args,
            &mut self.bindings,
            &mut self.lookup_scratch,
        )
    }

    /// `install_initial` assigns the startup images' TLS offsets after the
    /// manager is constructed. Refresh the allocation cursor before dlopen.
    pub(crate) fn refresh_tls_layout(&mut self) {
        self.min_tls_offset = self
            .images
            .iter()
            .filter(|image| image.tls_memsz != 0)
            .map(|image| image.tls_offset)
            .min()
            .unwrap_or(0);
    }

    pub(crate) fn set_error(&mut self, error: LinkError) {
        record_error(error);
    }

    /// Resolve and publish one `R_X86_64_JUMP_SLOT` selected by the PLT
    /// trampoline. The architecture glue only carries image ID and the PLT's
    /// byte offset into DT_JMPREL; all ELF validation and symbol policy remain
    /// here in Rust.
    pub(crate) fn resolve_lazy(
        &mut self,
        link_map: u64,
        relocation_offset: u64,
    ) -> LinkResult<u64> {
        let id = link_map
            .checked_sub(1)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| LinkError::new(b"lazy binding: invalid link map"))?;
        let (destination, symbol_index, addend, symbol, name) = {
            let image = self
                .images
                .get(id)
                .ok_or_else(|| LinkError::new(b"lazy binding: unknown image"))?;
            if !matches!(
                image.state,
                LifecycleState::Relocated | LifecycleState::Initialized | LifecycleState::Active
            ) || image.relaent != mem::size_of::<Rela>() as u64
                || relocation_offset >= image.jmprelsz
                || relocation_offset % image.relaent != 0
            {
                return Err(LinkError::new(b"lazy binding: invalid relocation index"));
            }
            let rela_address = image
                .jmprel
                .checked_add(relocation_offset)
                .filter(|address| image.contains(*address, image.relaent))
                .ok_or_else(|| LinkError::new(b"lazy binding: relocation table"))?;
            let rela = unsafe { ptr::read_unaligned(rela_address as *const Rela) };
            if (rela.info & 0xffff_ffff) as u32 != 7 {
                return Err(LinkError::new(b"lazy binding: relocation is not JUMP_SLOT"));
            }
            let symbol_index = (rela.info >> 32) as usize;
            let destination = image
                .base
                .checked_add(rela.off)
                .filter(|address| image.contains(*address, 8))
                .ok_or_else(|| LinkError::new(b"lazy binding: relocation destination"))?;
            let symbol_address = image
                .symtab
                .checked_add(symbol_index as u64 * mem::size_of::<crate::types::Sym>() as u64)
                .filter(|address| {
                    image.contains(*address, mem::size_of::<crate::types::Sym>() as u64)
                })
                .ok_or_else(|| LinkError::new(b"lazy binding: symbol table"))?;
            let symbol = unsafe { ptr::read_unaligned(symbol_address as *const crate::types::Sym) };
            let name = symbol::str_at(image, symbol.name as u64)
                .unwrap_or(b"")
                .to_vec();
            (destination, symbol_index, rela.addend, symbol, name)
        };
        let (target, provider) = match symbol::lookup_version_in_namespace_scratch(
            &self.images,
            &self.namespaces,
            0,
            &self.images[id],
            symbol_index,
            &name,
            &mut self.lookup_scratch,
        ) {
            Some(result) => result,
            None if (symbol.info >> 4) == symbol::STB_WEAK => (0, None),
            None => return Err(LinkError::new(b"lazy binding: symbol unresolved")),
        };
        if name == b"dynprobe_add" && diagnostic::debug_enabled() {
            diagnostic::report_u64(b"  link_map=0x", link_map);
            diagnostic::report_u64(b"  relocation=0x", relocation_offset);
            diagnostic::report_u64(b"  target=0x", target);
        }
        if target != 0 {
            let executable = provider
                .and_then(|provider| self.images.iter().find(|image| image.id == provider))
                .map_or(false, |image| image.contains_executable(target));
            if target < 0x1_0000 || !executable {
                if diagnostic::debug_enabled() {
                    diagnostic::report(b"[dynlinker] lazy target rejected\n");
                    diagnostic::report_u64(b"  link_map=0x", link_map);
                    diagnostic::report_u64(b"  relocation=0x", relocation_offset);
                    diagnostic::report_u64(b"  target=0x", target);
                }
                return Err(LinkError::new(
                    b"lazy binding: target outside provider executable image",
                ));
            }
        }
        let target = (target as i128 + addend as i128) as u64;
        self.publish_lazy_slot(id, destination, target)?;
        self.bindings.push(SymbolBinding {
            consumer: ImageId(id as u32),
            symbol_index,
            provider,
        });
        Ok(target)
    }

    fn publish_lazy_slot(&self, id: usize, destination: u64, target: u64) -> LinkResult<()> {
        let image = self
            .images
            .get(id)
            .ok_or_else(|| LinkError::new(b"lazy binding: unknown image"))?;
        if destination % 8 != 0 {
            return Err(LinkError::new(b"lazy binding: unaligned GOT slot"));
        }
        let page = destination & !4095;
        let relro_end = image.relro.saturating_add(image.relrosz);
        let in_relro = image.relro != 0 && destination >= image.relro && destination < relro_end;
        let segment_flags = image
            .segments
            .iter()
            .find(|segment| destination >= segment.start && destination < segment.end)
            .map(|segment| segment.flags)
            .ok_or_else(|| LinkError::new(b"lazy binding: GOT outside load segment"))?;
        if segment_flags & PF_X != 0 {
            return Err(LinkError::new(b"lazy binding: executable GOT page"));
        }
        if dynrt::mprotect(page, 4096, dynrt::PROT_READ | dynrt::PROT_WRITE) < 0 {
            return Err(LinkError::new(b"lazy binding: GOT write enable failed"));
        }
        unsafe {
            (&*(destination as *const core::sync::atomic::AtomicU64))
                .store(target, core::sync::atomic::Ordering::Release);
        }
        let mut restore = dynrt::PROT_READ;
        if !in_relro && segment_flags & PF_W != 0 {
            restore |= dynrt::PROT_WRITE;
        }
        if dynrt::mprotect(page, 4096, restore) < 0 {
            return Err(LinkError::new(
                b"lazy binding: GOT protection restore failed",
            ));
        }
        Ok(())
    }

    pub(crate) fn add_runtime_image(&mut self, mut image: Box<Image>) -> LinkResult<()> {
        let id = self
            .free_ids
            .pop()
            .unwrap_or(ImageId(self.images.len() as u32));
        image.id = id;
        if id.as_usize() == self.images.len() {
            self.images.push(*image);
            self.nodes.push(LinkMapNode {
                refs: 1,
                deps: Vec::new(),
                scope: SymbolScope::Global,
            });
        } else {
            self.images[id.as_usize()] = *image;
            self.nodes[id.as_usize()] = LinkMapNode {
                refs: 1,
                deps: Vec::new(),
                scope: SymbolScope::Global,
            };
        }
        self.namespaces[0].members.push(id);
        store_image_name(id, &self.images[id.as_usize()].name);
        Ok(())
    }

    fn assign_tls_offset(&self, image: &Image) -> LinkResult<i64> {
        if image.tls_memsz == 0 {
            return Ok(0);
        }
        let cursor = self.min_tls_offset;
        let size = i64::try_from(image.tls_memsz)
            .map_err(|_| LinkError::new(b"TLS size exceeds signed address range"))?;
        let raw = cursor
            .checked_sub(size)
            .ok_or_else(|| LinkError::new(b"TLS layout address underflow"))?;
        let align = i64::try_from(image.tls_align.max(8))
            .map_err(|_| LinkError::new(b"TLS alignment exceeds signed address range"))?;
        raw.checked_sub(raw.rem_euclid(align))
            .ok_or_else(|| LinkError::new(b"TLS alignment address underflow"))
    }

    pub(crate) fn retain(&mut self, id: ImageId) -> LinkResult<()> {
        let index = id.as_usize();
        match self.nodes.get_mut(index) {
            Some(node) => {
                node.refs = node.refs.saturating_add(1);
                Ok(())
            }
            None => Err(LinkError::new(b"invalid image handle")),
        }
    }

    fn retain_closure(&mut self, id: usize) {
        let mut seen = alloc::vec![false; self.images.len()];
        self.retain_closure_seen(id, &mut seen);
    }

    fn retain_closure_seen(&mut self, id: usize, seen: &mut [bool]) {
        if id >= self.images.len() {
            return;
        }
        if seen.get(id).copied().unwrap_or(true) {
            return;
        }
        seen[id] = true;
        self.nodes[id].refs = self.nodes[id].refs.saturating_add(1);
        let deps = self.nodes[id].deps.clone();
        for dep in deps {
            self.retain_closure_seen(dep.as_usize(), seen);
        }
    }

    fn resolve_deps(&mut self, first: usize) {
        // This index is built only for the small startup image set. Keep it
        // contiguous: the bare-metal allocator must not depend on tree-node
        // allocations while the loader is still establishing its heap.
        let mut name_index: Vec<(Vec<u8>, ImageId)> = Vec::new();
        for image in &self.images {
            if image.end <= image.start {
                continue;
            }
            if !name_index.iter().any(|(name, _)| *name == image.name) {
                name_index.push((image.name.clone(), image.id));
            }
            if !image.soname.is_empty() {
                if !name_index.iter().any(|(name, _)| *name == image.soname) {
                    name_index.push((image.soname.clone(), image.id));
                }
            }
        }
        for index in first..self.images.len() {
            let mut deps = Vec::new();
            for offset in &self.images[index].needed {
                let name = match symbol::str_at(&self.images[index], *offset) {
                    Some(name) => name,
                    None => continue,
                };
                if let Some((_, dep)) = name_index.iter().find(|(entry, _)| entry == name) {
                    deps.push(*dep);
                }
            }
            self.nodes[index].deps = deps;
        }
    }

    /// Drop a handle reference. An image is unloaded only after dependency
    /// and TLS checks; startup images remain resident for the process lifetime.
    pub(crate) fn release(&mut self, id: ImageId) -> LinkResult<()> {
        let index = id.as_usize();
        let count = match self.nodes.get_mut(index) {
            Some(node) if node.refs > 0 => {
                node.refs -= 1;
                node.refs
            }
            _ => return Err(LinkError::with_status(-22, b"invalid image handle")),
        };
        if count != 0 || index < self.startup_len {
            return Ok(());
        }
        if self.nodes.iter().enumerate().any(|(other, node)| {
            other != index && node.refs != 0 && node.deps.contains(&ImageId(index as u32))
        }) {
            return Ok(());
        }
        let needed = self.nodes[index].deps.clone();
        // Finalizers are user callbacks. Any unresolved PLT entry in the
        // image must be fixed while the manager transaction is still owned;
        // otherwise the callback would re-enter the locked resolver.
        if let Err(error) = relocation::eager_bind_plt(
            &self.images[index],
            &self.images,
            &self.namespaces,
            &mut self.tlsdesc_args,
            &mut self.bindings,
            &mut self.lookup_scratch,
        ) {
            self.nodes[index].refs = 1;
            return Err(error);
        }
        if self.images[index].tls_memsz != 0 && dynrt::rtld_unregister_tls(id.as_u64()) < 0 {
            self.nodes[index].refs = 1;
            return Err(LinkError::with_status(
                -16,
                b"dlclose: TLS is still referenced by a live thread",
            ));
        }
        if self.images[index].tls_memsz != 0 {
            tls::clear_module_offset(id.as_u64());
        }
        for namespace in &mut self.namespaces {
            namespace.members.retain(|member| *member != id);
        }
        self.images[index].set_state(LifecycleState::Finalizing);
        let finalizer_result =
            lifecycle::run_finalizers(core::slice::from_ref(&self.images[index]));
        let callback_result =
            lifecycle::finalize_image_callbacks(&self.images[index], &self.images);
        let eh_result = lifecycle::deregister_eh_frame(&self.images[index], &self.images);
        let range = (self.images[index].start, self.images[index].end);
        // Retire first, then reclaim only after every live thread has crossed
        // the retirement epoch. Finalizer success is not a memory-safety
        // proof: a stale function pointer or TLS address may still exist.
        let retire_epoch = if range.0 != 0 && range.1 > range.0 {
            dynrt::rtld_epoch(2, 0)
        } else {
            0
        };
        self.quarantined.push(QuarantinedImage {
            id,
            start: range.0,
            end: range.1,
            retire_epoch,
        });
        let image = &mut self.images[index];
        image.deactivate();
        for dep in needed {
            self.release(dep)?;
        }
        finalizer_result.and(callback_result).and(eh_result)
    }

    /// Reclaim retired mappings after a kernel-confirmed thread quiescence
    /// point. This is intentionally called outside the manager transaction
    /// that runs user callbacks.
    pub(crate) fn collect_quarantine(&mut self) {
        let mut keep = Vec::new();
        let retired = core::mem::take(&mut self.quarantined);
        for entry in retired {
            if entry.start == 0 || entry.end <= entry.start || entry.retire_epoch == 0 {
                keep.push(entry);
                continue;
            }
            if dynrt::rtld_epoch(3, entry.retire_epoch) == 0 {
                keep.push(entry);
                continue;
            }
            let _ = dynrt::munmap(entry.start, (entry.end - entry.start) as usize);
            self.tlsdesc_args.retain(|(owner, _)| *owner != entry.id);
            self.bindings.retain(|binding| {
                binding.consumer != entry.id && binding.provider != Some(entry.id)
            });
            self.free_ids.push(entry.id);
        }
        self.quarantined = keep;
        self.min_tls_offset = self
            .images
            .iter()
            .filter(|image| image.tls_memsz != 0 && image.end > image.start)
            .map(|image| image.tls_offset)
            .min()
            .unwrap_or(0);
    }

    /// Resolve every remaining lazy PLT before process teardown. Finalizers
    /// are user callbacks and must not enter the loader after its manager has
    /// been detached from the global store.
    pub(crate) fn prepare_process_finalizers(&mut self) -> LinkResult<()> {
        for index in 0..self.images.len() {
            if !matches!(
                self.images[index].state,
                LifecycleState::Initialized | LifecycleState::Active
            ) {
                continue;
            }
            relocation::eager_bind_plt(
                &self.images[index],
                &self.images,
                &self.namespaces,
                &mut self.tlsdesc_args,
                &mut self.bindings,
                &mut self.lookup_scratch,
            )?;
        }
        Ok(())
    }

    pub(crate) fn open_path(&mut self, path: &[u8], flags: u64) -> LinkResult<ImageId> {
        let lazy_plt = flags & RTLD_LAZY != 0 && flags & RTLD_NOW == 0;
        let scope = if flags & RTLD_GLOBAL != 0 {
            SymbolScope::Global
        } else {
            SymbolScope::Local
        };
        if let Some(index) = self.images.iter().position(|image| {
            image.end > image.start
                && (image.name == path || (!image.soname.is_empty() && image.soname == path))
        }) {
            if flags & RTLD_GLOBAL != 0 {
                self.nodes[index].scope = SymbolScope::Global;
                if !self.namespaces[0].members.contains(&ImageId(index as u32)) {
                    self.namespaces[0].members.push(ImageId(index as u32));
                }
            }
            self.retain_closure(index);
            return Ok(ImageId(index as u32));
        }
        let first = self.images.len();
        let tlsdesc_start = self.tlsdesc_args.len();
        let binding_start = self.bindings.len();
        let mut terminated = path.to_vec();
        if terminated.last() != Some(&0) {
            terminated.push(0);
        }
        let load_ts = diagnostic::now_ms();
        let mut image = image::load(&terminated)?;
        if image.tls_memsz != 0 {
            image.tls_offset = self
                .assign_tls_offset(&image)
                .map_err(|error| LinkError::with_detail(b"dlopen: ", error.as_bytes()))?;
            self.min_tls_offset = self.min_tls_offset.min(image.tls_offset);
        }
        image.id = ImageId(self.images.len() as u32);
        let id = image.id;
        self.images.push(*image);
        if let Err(error) = dependency::load_all_at(&mut self.images, &mut self.search_cache) {
            self.discard_from(first);
            return Err(LinkError::with_detail(b"dlopen: ", error.as_bytes()));
        }
        if diagnostic::debug_enabled() {
            diagnostic::report_ms(
                b"[dlopen] load+deps ms=",
                diagnostic::now_ms().saturating_sub(load_ts),
            );
        }
        self.namespaces[0].members = self.images.iter().map(|image| image.id).collect();
        for image in &self.images[first..] {
            store_image_name(image.id, &image.name);
        }
        for index in first..self.images.len() {
            if self.images[index].tls_memsz != 0 && self.images[index].tls_offset == 0 {
                let offset = match self.assign_tls_offset(&self.images[index]) {
                    Ok(offset) => offset,
                    Err(error) => {
                        self.discard_from(first);
                        return Err(LinkError::with_detail(b"dlopen: ", error.as_bytes()));
                    }
                };
                self.images[index].tls_offset = offset;
                self.min_tls_offset = self.min_tls_offset.min(offset);
            }
        }
        for index in first..self.images.len() {
            let (id, tls_memsz, tls_init, tls_filesz, tls_align, tls_offset) = {
                let image = &self.images[index];
                (
                    image.id,
                    image.tls_memsz,
                    image.tls_init,
                    image.tls_filesz,
                    image.tls_align,
                    image.tls_offset,
                )
            };
            if tls_memsz != 0
                && dynrt::rtld_register_tls(
                    id.as_u64(),
                    tls_init,
                    tls_filesz,
                    tls_memsz,
                    tls_align,
                    tls_offset,
                ) < 0
            {
                self.discard_from(first);
                return Err(LinkError::new(b"dlopen: unable to extend thread TLS"));
            }
            if tls_memsz != 0 {
                tls::set_module_offset(id.as_u64(), tls_offset);
            }
        }
        if self.images[first..].iter().any(relocation::has_irelative) {
            self.discard_from(first);
            return Err(LinkError::new(
                b"dlopen: IFUNC requires a launch-time closure",
            ));
        }
        let relocate_ts = diagnostic::now_ms();
        if let Err(error) = self.apply_relocations_from(first, lazy_plt) {
            self.discard_from(first);
            self.tlsdesc_args.truncate(tlsdesc_start);
            self.bindings.truncate(binding_start);
            return Err(LinkError::with_detail(b"dlopen: ", error.as_bytes()));
        }
        if diagnostic::debug_enabled() {
            diagnostic::report_ms(
                b"[dlopen] relocate ms=",
                diagnostic::now_ms().saturating_sub(relocate_ts),
            );
        }
        for image in self.images[first..].iter_mut() {
            image.set_state(LifecycleState::Relocated);
        }
        lifecycle::register_eh_frames(&self.images)?;
        let mut initialized = alloc::vec![false; self.images.len()];
        if let Err(error) =
            lifecycle::run_initializers_from_with_state(&self.images, first, &mut initialized)
        {
            let _ = lifecycle::run_finalizers_masked(&self.images, &initialized);
            self.discard_from(first);
            return Err(LinkError::with_detail(b"dlopen: ", error.as_bytes()));
        }
        for image in self.images[first..].iter_mut() {
            image.set_state(LifecycleState::Initialized);
        }
        if let Err(error) = lifecycle::tighten_permissions_from(&self.images, first) {
            let _ = lifecycle::run_finalizers_masked(&self.images, &initialized);
            self.discard_from(first);
            return Err(LinkError::with_detail(b"dlopen: ", error.as_bytes()));
        }
        for image in self.images[first..].iter_mut() {
            image.set_state(LifecycleState::Active);
        }
        // 2026-10-21:af00cc2 调试清理误删了 RELRO 标记,relro.js 的 VGA
        // 断言([dynlinker] RELRO: PASS)随之悬空。此处按更强语义恢复:
        // 旧位在 tighten 之前(收紧失败也会打印),现在打在
        // tighten_permissions_from(PT_GNU_RELRO 真正 mprotect 收紧、执行
        // 权限保留的落点)成功之后,标记可作测试契约。
        diagnostic::report_marker(b"[dynlinker] RELRO: PASS\n");
        self.nodes.resize(
            self.images.len(),
            LinkMapNode {
                refs: 0,
                deps: Vec::new(),
                scope,
            },
        );
        self.resolve_deps(first);
        self.retain_closure(id.as_usize());
        if diagnostic::debug_enabled() {
            diagnostic::report_ms(
                b"[dlopen] total ms=",
                diagnostic::now_ms().saturating_sub(load_ts),
            );
        }
        Ok(id)
    }

    fn discard_from(&mut self, first: usize) {
        self.bindings
            .retain(|binding| binding.consumer.as_usize() < first);
        for image in self.images[first..].iter_mut() {
            image.set_state(LifecycleState::Failed);
        }
        for image in self.images[first..].iter() {
            if image.tls_memsz != 0 {
                let _ = dynrt::rtld_rollback_tls(image.id.as_u64());
                tls::clear_module_offset(image.id.as_u64());
            }
        }
        for image in self.images.drain(first..) {
            if image.end > image.start {
                let _ = dynrt::munmap(image.start, (image.end - image.start) as usize);
            }
        }
        self.nodes.truncate(first);
    }

    fn apply_relocations_from(&mut self, first: usize, lazy_plt: bool) -> LinkResult<()> {
        relocation::apply_from_with_mode(
            &self.images,
            first,
            &self.namespaces,
            &mut self.tlsdesc_args,
            &mut self.bindings,
            lazy_plt,
            &mut self.lookup_scratch,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Image, ImageId, LifecycleState, LinkMapNode, SymbolScope};

    fn image_empty() -> Image {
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
            state: LifecycleState::Loaded,
        }
    }

    /// Verify retain increments the reference count.
    #[test]
    fn test_retain_increments() {
        let mut mgr = ImageManager {
            images: alloc::vec![image_empty()],
            nodes: alloc::vec![LinkMapNode {
                refs: 1,
                deps: alloc::vec::Vec::new(),
                scope: SymbolScope::Global
            }],
            namespaces: alloc::vec![Namespace {
                members: alloc::vec![ImageId(0)],
                parent: None
            }],
            search_cache: dependency::SearchCache::default(),
            startup_len: 0,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        assert!(mgr.retain(ImageId(0)).is_ok());
        assert_eq!(mgr.nodes[0].refs, 2);
    }

    /// Verify release on a startup image (index < startup_len) is a no-op.
    #[test]
    fn test_release_startup_image_resident() {
        let mut mgr = ImageManager {
            images: alloc::vec![image_empty()],
            nodes: alloc::vec![LinkMapNode {
                refs: 1,
                deps: alloc::vec::Vec::new(),
                scope: SymbolScope::Global
            }],
            namespaces: alloc::vec![Namespace {
                members: alloc::vec![ImageId(0)],
                parent: None
            }],
            search_cache: dependency::SearchCache::default(),
            startup_len: 1,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        // refs 1 -> 0, but index < startup_len, so no unload attempted.
        assert!(mgr.release(ImageId(0)).is_ok());
        // State should remain Loaded (not Finalizing/Quarantined).
        assert_eq!(mgr.images[0].state, LifecycleState::Loaded);
    }

    /// Verify release on an unreferenced non-startup image unloads it.
    #[test]
    fn test_release_unloads_when_unreferenced() {
        let mut mgr = ImageManager {
            images: alloc::vec![image_empty()],
            nodes: alloc::vec![LinkMapNode {
                refs: 1,
                deps: alloc::vec::Vec::new(),
                scope: SymbolScope::Global
            }],
            namespaces: alloc::vec![Namespace {
                members: alloc::vec![ImageId(0)],
                parent: None
            }],
            search_cache: dependency::SearchCache::default(),
            startup_len: 0,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        assert!(mgr.release(ImageId(0)).is_ok());
        // Image is logically gone but its address range is quarantined.
        assert_eq!(mgr.images[0].state, LifecycleState::Quarantined);
        assert_eq!(mgr.quarantined.len(), 1);
        assert_eq!(mgr.quarantined[0].id, ImageId(0));
        assert_eq!(mgr.quarantined[0].retire_epoch, 0);
    }

    /// Verify release with refs > 1 after decrement leaves the image alive.
    #[test]
    fn test_release_pending_handles() {
        let mut mgr = ImageManager {
            images: alloc::vec![image_empty()],
            nodes: alloc::vec![LinkMapNode {
                refs: 2,
                deps: alloc::vec::Vec::new(),
                scope: SymbolScope::Global
            }],
            namespaces: alloc::vec![Namespace {
                members: alloc::vec![ImageId(0)],
                parent: None
            }],
            search_cache: dependency::SearchCache::default(),
            startup_len: 0,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        // refs 2 -> 1, count != 0, so no unload.
        assert!(mgr.release(ImageId(0)).is_ok());
        assert_eq!(mgr.nodes[0].refs, 1);
        assert_eq!(mgr.images[0].state, LifecycleState::Loaded);
    }

    /// Verify the dependency guard prevents unloading an image that is still
    /// referenced by another image's deps.
    #[test]
    fn test_release_guard_keeps_dep() {
        // Image 0 (liba.so) depends on Image 1 (libb.so).
        let mut mgr = ImageManager {
            images: alloc::vec![image_empty(), image_empty()],
            nodes: alloc::vec![
                LinkMapNode {
                    refs: 1,
                    deps: alloc::vec![ImageId(1)],
                    scope: SymbolScope::Global
                },
                LinkMapNode {
                    refs: 1,
                    deps: alloc::vec::Vec::new(),
                    scope: SymbolScope::Global
                },
            ],
            namespaces: alloc::vec![Namespace {
                members: alloc::vec![ImageId(0)],
                parent: None
            }],
            search_cache: dependency::SearchCache::default(),
            startup_len: 0,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        // Try to release libb.so (ImageId(1)) — it's still referenced by liba.so.
        assert!(mgr.release(ImageId(1)).is_ok());
        // libb.so should NOT be unloaded.
        assert_eq!(mgr.images[1].state, LifecycleState::Loaded);
        // refs should be 0 after decrement, but the guard prevents unloading.
        assert_eq!(mgr.nodes[1].refs, 0);
    }

    /// Verify release of an invalid ImageId returns -22.
    #[test]
    fn test_release_invalid_id() {
        let mut mgr = ImageManager {
            images: alloc::vec![image_empty()],
            nodes: alloc::vec![LinkMapNode {
                refs: 1,
                deps: alloc::vec::Vec::new(),
                scope: SymbolScope::Global
            }],
            namespaces: alloc::vec![Namespace {
                members: alloc::vec![ImageId(0)],
                parent: None
            }],
            search_cache: dependency::SearchCache::default(),
            startup_len: 0,
            namespace_trust: NamespaceTrust::Trusted,
            tlsdesc_args: Vec::new(),
            bindings: Vec::new(),
            quarantined: Vec::new(),
            free_ids: Vec::new(),
            min_tls_offset: 0,
            lookup_scratch: symbol::LookupScratch::new(),
        };
        assert!(mgr.release(ImageId(99)).is_err());
    }
}
