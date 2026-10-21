#![no_main]
#![no_std]

#[allow(unused_extern_crates)]
extern crate dynrt;

extern crate alloc;

mod arch;
mod dependency;
mod diagnostic;
mod error;
mod generation;
mod image;
mod lifecycle;
mod relocation;
mod runtime;
mod socache;
mod symbol;
mod tls;
mod types;

use alloc::{boxed::Box, vec::Vec};
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::slice;
use core::sync::atomic::{AtomicBool, Ordering};
use error::LinkError;
use types::{aux, phdrs, Image, ImageId, LifecycleState, PT_PHDR};

// os 抽象层:forma 上指向 dynrt(裸 syscall 面)。宿主测试构建
// (cargo test)不含 dynrt——被测的两级命名查找/重定位逻辑不触 I/O,
// 这里提供仅编译面的桩,任何实际调用都会 panic。
#[cfg(target_os = "forma")]
pub(crate) use dynrt as os;

#[repr(C)]
pub struct DlInfo {
    pub dli_fname: *const u8,
    pub dli_fbase: *mut u8,
    pub dli_sname: *const u8,
    pub dli_saddr: *mut u8,
}

#[repr(C)]
pub struct DlFindObject {
    pub dlfo_flags: u64,
    pub dlfo_map_start: *mut u8,
    pub dlfo_map_end: *mut u8,
    pub dlfo_link_map: *mut u8,
    pub dlfo_eh_frame: *mut u8,
}

struct ManagerStore {
    locked: AtomicBool,
    value: UnsafeCell<Option<Box<runtime::ImageManager>>>,
}

unsafe impl Sync for ManagerStore {}

impl ManagerStore {
    const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(None),
        }
    }

    fn lock(&self) -> ManagerGuard<'_> {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        ManagerGuard { store: self }
    }

    /// ABI calls must not spin while an initializer or finalizer is executing
    /// with the manager borrowed. Returning busy is preferable to deadlocking
    /// the process or exposing a partially committed load transaction.
    fn try_lock(&self) -> Option<ManagerGuard<'_>> {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| ManagerGuard { store: self })
    }
}

static MANAGER_STORE: ManagerStore = ManagerStore::new();
static AUDIT_LOAD: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static AUDIT_UNLOAD: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static AUDIT_BIND: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
unsafe fn audit_call(slot: &core::sync::atomic::AtomicU64, a: u64, b: u64, c: u64) {
    let callback = slot.load(Ordering::Acquire);
    if callback != 0 {
        let callback: extern "C" fn(u64, u64, u64) = core::mem::transmute(callback);
        callback(a, b, c);
    }
}
struct ManagerGuard<'a> {
    store: &'a ManagerStore,
}

impl Drop for ManagerGuard<'_> {
    fn drop(&mut self) {
        self.store.locked.store(false, Ordering::Release);
    }
}

impl Deref for ManagerGuard<'_> {
    type Target = runtime::ImageManager;

    fn deref(&self) -> &Self::Target {
        unsafe {
            (*self.store.value.get())
                .as_ref()
                .expect("manager not installed")
        }
    }
}

impl DerefMut for ManagerGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe {
            (*self.store.value.get())
                .as_mut()
                .expect("manager not installed")
        }
    }
}

fn lock_manager() -> Option<ManagerGuard<'static>> {
    let guard = MANAGER_STORE.try_lock()?;
    if unsafe { (*guard.store.value.get()).is_some() } {
        Some(guard)
    } else {
        drop(guard);
        None
    }
}

fn lock_manager_wait() -> Option<ManagerGuard<'static>> {
    let guard = MANAGER_STORE.lock();
    if unsafe { (*guard.store.value.get()).is_some() } {
        Some(guard)
    } else {
        drop(guard);
        None
    }
}

fn record_busy_error() {
    runtime::record_error(LinkError::new(b"loader busy"));
}

struct LoaderEpochGuard;

impl Drop for LoaderEpochGuard {
    fn drop(&mut self) {
        let _ = os::rtld_epoch(0, 0);
    }
}

fn enter_loader_epoch() -> LoaderEpochGuard {
    let _ = os::rtld_epoch(1, 0);
    // Reclamation happens only after this call has announced a fresh read
    // epoch. In particular, dlclose must not unmap an image on the same ABI
    // return path that hands control back to its caller.
    if let Some(mut manager) = lock_manager() {
        manager.collect_quarantine();
    }
    LoaderEpochGuard
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UntrustedPolicy {
    Allow,
    Warn,
    Deny,
}

fn untrusted_policy() -> UntrustedPolicy {
    let mut value = [0u8; 16];
    match os::getenv(b"LD_SYSTEM_UNTRUSTED\0", &mut value) {
        length if length > 0 && (length as usize) <= value.len() => match &value[..length as usize]
        {
            b"allow" => UntrustedPolicy::Allow,
            b"deny" => UntrustedPolicy::Deny,
            _ => UntrustedPolicy::Warn,
        },
        _ => UntrustedPolicy::Warn,
    }
}

fn startup_untrusted(
    main: Box<Image>,
) -> error::LinkResult<Box<runtime::ImageManager>> {
    match untrusted_policy() {
        UntrustedPolicy::Deny => Err(LinkError::new(
            b"launch closure unavailable and untrusted namespaces are denied",
        )),
        UntrustedPolicy::Allow => {
            runtime::ImageManager::startup_untrusted(main)
        }
        UntrustedPolicy::Warn => {
            runtime::ImageManager::startup_untrusted(main)
        }
    }
}

const MAX_ABI_STRING: usize = 4096;

unsafe fn c_string(ptr: *const u8) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    for len in 0..MAX_ABI_STRING {
        if *ptr.add(len) == 0 {
            return Some(slice::from_raw_parts(ptr, len).to_vec());
        }
    }
    None
}

#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dlopen(path: *const u8, flags: u64) -> u64 {
    let _epoch = enter_loader_epoch();
    let path = match c_string(path) {
        Some(path) if !path.is_empty() => path,
        _ => {
            if let Some(mut manager) = lock_manager() {
                manager.set_error(LinkError::new(b"dlopen: invalid path"));
            } else {
                record_busy_error();
            }
            return 0;
        }
    };
    let mut manager = match lock_manager() {
        Some(manager) => manager,
        None => {
            record_busy_error();
            return 0;
        }
    };
    let result = match manager.open_path(&path, flags) {
        Ok(id) => id.as_u64() + 1,
        Err(error) => {
            manager.set_error(error);
            diagnostic::report(b"[dynlinker] dlopen failed\n");
            0
        }
    };
    drop(manager);
    if result != 0 {
        audit_call(&AUDIT_LOAD, result, flags, 0);
    }
    result
}

#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dlsym_with_caller(
    handle: u64,
    name: *const u8,
    caller_pc: u64,
) -> u64 {
    let _epoch = enter_loader_epoch();
    let name = match c_string(name) {
        Some(name) if !name.is_empty() => name,
        _ => {
            if let Some(mut manager) = lock_manager() {
                manager.set_error(LinkError::new(b"dlsym: invalid symbol name"));
            } else {
                record_busy_error();
            }
            return 0;
        }
    };
    let mut manager = match lock_manager() {
        Some(manager) => manager,
        None => {
            record_busy_error();
            return 0;
        }
    };
    if handle == u64::MAX {
        if caller_pc == 0 {
            manager.set_error(LinkError::new(b"dlsym: RTLD_NEXT caller unavailable"));
            return 0;
        }
        return match manager.lookup_next(caller_pc, &name) {
            Some(value) => value,
            None => {
                manager.set_error(LinkError::with_detail(b"dlsym: symbol not found: ", &name));
                0
            }
        };
    }
    if handle != 0 {
        let id = (handle - 1) as usize;
        if !manager
            .images()
            .iter()
            .any(|image| image.id.as_u64() == (handle - 1) && image.end > image.start)
        {
            manager.set_error(LinkError::new(b"dlsym: invalid image handle"));
            return 0;
        }
        let resolved = manager.lookup_local(id, &name);
        if name == b"lazycaller_add" && diagnostic::debug_enabled() {
            diagnostic::report_u64(b"  handle=0x", handle);
            diagnostic::report_u64(b"  image=0x", id as u64);
            diagnostic::report_u64(b"  value=0x", resolved.unwrap_or(0));
        }
        return match resolved {
            Some(value) if valid_symbol_address(manager.images(), value) => value,
            Some(value) => {
                manager.set_error(LinkError::new(b"dlsym: resolved address outside image"));
                diagnostic::report(b"[dynlinker] dlsym rejected address\n");
                diagnostic::report_u64(b"  handle=0x", handle);
                diagnostic::report_u64(b"  image=0x", (handle - 1) as u64);
                diagnostic::report_u64(b"  value=0x", value);
                0
            }
            None => {
                manager.set_error(LinkError::with_detail(b"dlsym: symbol not found: ", &name));
                0
            }
        };
    }
    match manager.lookup_global(&name) {
        Some(value) if valid_symbol_address(manager.images(), value) => value,
        Some(value) => {
            manager.set_error(LinkError::new(b"dlsym: resolved address outside image"));
            diagnostic::report(b"[dynlinker] dlsym rejected address\n");
            diagnostic::report_u64(b"  handle=0x", handle);
            diagnostic::report_u64(b"  value=0x", value);
            0
        }
        None => {
            manager.set_error(LinkError::with_detail(b"dlsym: symbol not found: ", &name));
            0
        }
    }
}

/// Compatibility entry for callers that used the old two-argument internal
/// ABI. RTLD_NEXT requires the caller-aware libsystem entry above.
#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dlsym(handle: u64, name: *const u8) -> u64 {
    __dynlinker_dlsym_with_caller(handle, name, 0)
}

fn valid_symbol_address(images: &[crate::types::Image], address: u64) -> bool {
    address >= 0x1_0000
        && images.iter().any(|image| {
            image
                .segments
                .iter()
                .any(|segment| address >= segment.start && address < segment.end)
        })
}

#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dlclose(handle: u64) -> i32 {
    let _epoch = enter_loader_epoch();
    if handle == 0 {
        return -22;
    }
    let mut manager = match lock_manager() {
        Some(manager) => manager,
        None => return -16,
    };
    let result = match manager.release(ImageId((handle - 1) as u32)) {
        Ok(()) => 0,
        Err(error) => {
            let status = error.status();
            manager.set_error(error);
            status
        }
    };
    drop(manager);
    if result == 0 {
        audit_call(&AUDIT_UNLOAD, handle, 0, 0);
    }
    result
}

#[no_mangle]
pub unsafe extern "C" fn __dynlinker_audit_register(load: u64, unload: u64, bind: u64) -> i32 {
    AUDIT_LOAD.store(load, Ordering::Release);
    AUDIT_UNLOAD.store(unload, Ordering::Release);
    AUDIT_BIND.store(bind, Ordering::Release);
    0
}

#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dlerror() -> *const u8 {
    runtime::take_error()
}

#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dladdr(address: *const u8, info: *mut DlInfo) -> i32 {
    let _epoch = enter_loader_epoch();
    if address.is_null() || info.is_null() {
        return 0;
    }
    let Some(manager) = lock_manager() else {
        record_busy_error();
        return 0;
    };
    let Some(image) = manager.image_for_address(address as u64) else {
        return 0;
    };
    let (sname, saddr) = crate::symbol::nearest_symbol(image, address as u64)
        .map(|(name, value)| (name.as_ptr(), value as *mut u8))
        .unwrap_or((core::ptr::null(), core::ptr::null_mut()));
    *info = DlInfo {
        // Image path storage is loader-owned and remains valid until dlclose.
        dli_fname: runtime::image_name_ptr(image.id),
        dli_fbase: image.base as *mut u8,
        dli_sname: sname,
        dli_saddr: saddr,
    };
    1
}

/// Forma dlinfo requests: 1=filename, 2=load bias, 3=namespace trust.
#[no_mangle]
pub unsafe extern "C" fn __dynlinker_dlinfo(handle: u64, request: i32, out: *mut u8) -> i32 {
    let _epoch = enter_loader_epoch();
    if out.is_null() || handle == 0 {
        return -22;
    }
    let Some(manager) = lock_manager() else {
        record_busy_error();
        return -16;
    };
    let id = ImageId((handle - 1) as u32);
    let Some(image) = manager
        .images()
        .iter()
        .find(|image| image.id == id && image.end > image.start)
    else {
        return -22;
    };
    match request {
        1 => {
            *(out as *mut *const u8) = runtime::image_name_ptr(id);
            0
        }
        2 => {
            *(out as *mut u64) = image.base;
            0
        }
        3 => {
            *(out as *mut u32) = if manager.namespace_trust() == runtime::NamespaceTrust::Trusted {
                0
            } else {
                1
            };
            0
        }
        _ => -22,
    }
}

#[no_mangle]
pub unsafe extern "C" fn _dl_find_object(address: *const u8, result: *mut DlFindObject) -> i32 {
    if address.is_null() || result.is_null() {
        return -1;
    }
    let Some(manager) = lock_manager() else {
        record_busy_error();
        return -1;
    };
    let Some(image) = manager.image_for_address(address as u64) else {
        return -1;
    };
    *result = DlFindObject {
        dlfo_flags: 0,
        dlfo_map_start: image.start as *mut u8,
        dlfo_map_end: image.end as *mut u8,
        // FormaOS exposes stable ImageId handles rather than an unsafe
        // mutable link_map pointer.
        dlfo_link_map: (image.id.as_u64() + 1) as *mut u8,
        dlfo_eh_frame: image.eh_frame as *mut u8,
    };
    0
}

/// Called only by the architecture PLT trampoline. It never invokes user
/// code: symbol lookup and the one-shot GOT publication run under the loader
/// transaction lock, then the trampoline tail-jumps to the returned target.
#[no_mangle]
pub extern "C" fn __dynlinker_lazy_resolve(link_map: u64, relocation_index: u64) -> u64 {
    let _epoch = enter_loader_epoch();
    let mut manager = match lock_manager_wait() {
        Some(manager) => manager,
        None => return 0,
    };
    let result = match manager.resolve_lazy(link_map, relocation_index) {
        Ok(target) => target,
        Err(error) => {
            manager.set_error(error);
            0
        }
    };
    drop(manager);
    if result != 0 {
        unsafe {
            audit_call(&AUDIT_BIND, link_map, relocation_index, result);
        }
    }
    result
}

/// The PLT trampoline never receives a usable target on this path.  Abort
/// explicitly instead of allowing its tail jump to execute address zero.
#[no_mangle]
pub extern "C" fn __dynlinker_lazy_failure() -> ! {
    diagnostic::fatal(b"dynlinker: lazy resolver failed\n")
}

#[no_mangle]
pub extern "C" fn __dynlinker_fini(code: i32) -> ! {
    let manager = {
        let guard = MANAGER_STORE.lock();
        unsafe { (*guard.store.value.get()).take() }
    };
    if let Some(mut manager) = manager {
        if manager.prepare_process_finalizers().is_err() {
            diagnostic::report(b"[dynlinker] fini: eager binding failed\n");
        }
        let _ = lifecycle::run_process_finalizers(manager.images());
        // The kernel reclaims this remaining loader state atomically at exit.
        core::mem::forget(manager);
    }
    os::exit(code)
}

// 测试构建里 libtest 自带 main;此处 main 仅供 dynrt 蹦床跳转(forma)。
#[cfg_attr(test, allow(dead_code))]
#[cfg_attr(not(test), no_mangle)]
pub extern "C" fn main() {
    let phdr = aux(3);
    let phent = aux(4) as usize;
    let phnum = aux(5) as usize;
    let raw_entry = aux(9);
    let entry = raw_entry;
    if phdr == 0 || phent == 0 || phnum == 0 || entry == 0 {
        diagnostic::fatal(b"dynlinker: invalid auxiliary vector\n");
    }

    let main_ph = unsafe { phdrs(phdr, phnum, phent) };
    // 启动耗时遥测(DYNLINKER_DEBUG=true 时输出到 stderr)。
    // 分段戳(deps/tls/reloc/perm/eh/init)为累计值:上阶段与本阶段
    // 之差即该阶段耗时——per-exec 启动税归因(2026-10-14 提速治理)。
    let t0 = {
        let mut ts = os::Timespec::default();
        unsafe { os::clock_gettime(1, &mut ts) };
        ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
    };
    let dbg = diagnostic::debug_enabled();
    let stamp = |label: &[u8]| {
        if !dbg {
            return;
        }
        let mut ts = os::Timespec::default();
        unsafe { os::clock_gettime(1, &mut ts) };
        let ms = ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000;
        diagnostic::report_u64(label, ms.saturating_sub(t0));
    };
    let main_base = main_ph
        .iter()
        .find(|p| p.typ == PT_PHDR)
        .map(|p| phdr.wrapping_sub(p.va))
        .unwrap_or(0);
    let mut main = match Image::from_dynamic(main_base, &main_ph) {
        Some(object) => object,
        None => diagnostic::fatal(b"dynlinker: invalid main image\n"),
    };
    main.name = b"<main>".to_vec();
    main.id = ImageId(0);

    let launch_closure = generation::Generation::load_id().and_then(|generation_id| {
        let closure = generation::Generation::load_closure()?;
        if closure.generation == generation_id {
            Some(closure)
        } else {
            None
        }
    });
    let closure_images = launch_closure
        .as_ref()
        .map(|closure| closure.images.as_slice());
    let (manager_result, closure_used) = match closure_images {
        Some(images) => match runtime::ImageManager::startup_with_closure(main.clone(), images) {
            Ok(manager) => (Ok(manager), true),
            Err(_) => (startup_untrusted(main), false),
        },
        None => (startup_untrusted(main), false),
    };
    // 2026-10-21:启动路径必须显式可辨(closure.js 契约:trusted 闭包 PASS,
    // 或显式 untrusted 回退)。旧 unavailable/namespace: UNTRUSTED 标记在
    // 严格两级查找重做与 af00cc2 调试清理中被删,断言悬空;且 trusted 分支
    // 历史上从无输出(测试的 closure 分支从未可能命中)。按互斥双分支恢复,
    // 不受 DYNLINKER_DEBUG 门控——这是测试契约标记,非调试遥测。
    if closure_used {
        diagnostic::report(b"[dynlinker] launch closure: PASS\n");
    } else {
        diagnostic::report(b"[dynlinker] launch closure: unavailable\n");
        diagnostic::report(b"[dynlinker] namespace: UNTRUSTED\n");
    }
    let mut manager = match manager_result {
        Ok(manager) => manager,
        Err(error) => { diagnostic::report(b"dynlinker: dependency load failed: "); diagnostic::report(error.as_bytes()); diagnostic::fatal(b"\n"); }
    };
    stamp(b"[dynlk] deps ms=");
    let loader_base = aux(7);
    if loader_base != 0 {
        let mut loader = match unsafe { Image::from_loaded(loader_base) } {
            Some(loader) => loader,
            None => diagnostic::fatal(b"dynlinker: invalid interpreter image\n"),
        };
        loader.name = b"<dynlinker>".to_vec();
        if manager.add_runtime_image(loader).is_err() {
            diagnostic::fatal(b"dynlinker: interpreter registration failed\n");
        }
    }

    let mut tls = tls::Manager::new();
    for image in manager.images() {
        tls.register(image);
    }
    if !tls.install_initial(manager.images_mut()) {
        diagnostic::fatal(b"dynlinker: TLS setup failed\n");
    }
    manager.refresh_tls_layout();
    for image in manager.images() {
        if image.tls_memsz != 0
            && os::rtld_register_tls(
                image.id.as_u64(),
                image.tls_init,
                image.tls_filesz,
                image.tls_memsz,
                image.tls_align,
                image.tls_offset,
            ) < 0
        {
            diagnostic::fatal(b"dynlinker: TLS registration failed\n");
        }
    }
    stamp(b"[dynlk] tls ms=");
    if manager.apply_relocations().is_err() {
        diagnostic::fatal(b"dynlinker: relocation failed\n");
    }
    stamp(b"[dynlk] reloc ms=");
    for image in manager.images_mut() {
        image.set_state(LifecycleState::Relocated);
    }
    // register_eh_frames 会执行 libsystem 的 __forma_register_frame_range，
    // 而共享库是 mmap(RW) 加载的（默认 NX），必须先收紧权限到 RX 才能取指。
    // 此前 tighten 在 run_initializers 之后，导致此处取指 #PF(NX) 死循环。
    if lifecycle::tighten_permissions(manager.images()).is_err() {
        diagnostic::fatal(b"dynlinker: mprotect failed\n");
    }
    stamp(b"[dynlk] perm ms=");
    if lifecycle::register_eh_frames(manager.images()).is_err() {
        diagnostic::fatal(b"dynlinker: EH frame registration failed\n");
    }
    stamp(b"[dynlk] eh ms=");
    if lifecycle::run_initializers(manager.images()).is_err() {
        diagnostic::fatal(b"dynlinker: initializer failed\n");
    }
    stamp(b"[dynlk] init ms=");
    for image in manager.images_mut() {
        image.set_state(LifecycleState::Initialized);
    }
    for image in manager.images_mut() {
        image.set_state(LifecycleState::Active);
    }

    // 主程序入口：优先解析 libsystem 提供的 __forma_entry（macOS dyld 语义），
    // 回退到内核 AT_ENTRY（静态/无依赖程序）。
    let entry = symbol::lookup(manager.images(), b"__forma_entry").unwrap_or(entry);

    {
        let guard = MANAGER_STORE.lock();
        unsafe {
            *guard.store.value.get() = Some(manager);
        }
    }
    if os::rtld_register_fini(__dynlinker_fini as usize as u64) < 0 {
        diagnostic::fatal(b"dynlinker: finalizer registration failed\n");
    }

    let initial_stack = os::rt::initial_stack();
    if initial_stack.is_null() {
        diagnostic::fatal(b"dynlinker: missing initial stack\n");
    }
    if diagnostic::debug_enabled() {
        let mut ts = os::Timespec::default();
        unsafe { os::clock_gettime(1, &mut ts) };
        let ms = ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000;
        diagnostic::report_u64(b"[dynlk] startup ms=", ms.saturating_sub(t0));
    }
    // The kernel validates both addresses and rewrites the pending user
    // return frame. Keeping this transition in the syscall ABI removes the
    // loader's dependency on architecture-specific stack manipulation.
    let result = os::rtld_enter(entry, initial_stack as u64);
    if result < 0 {
        diagnostic::fatal(b"dynlinker: entry handoff failed\n");
    }
}
