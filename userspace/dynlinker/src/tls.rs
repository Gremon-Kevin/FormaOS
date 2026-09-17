use core::ptr;
use core::sync::atomic::{AtomicI64, Ordering};
use libos as os;

use crate::diagnostic;
use crate::types::Image;

const TCB_BYTES: usize = 32;
// Keep a private, already-mapped window below the initial TLS image. Dynamic
// TLS modules can then be installed without replacing unrelated user pages.
const TLS_GROW_RESERVE: usize = 64 * 4096;
const DTV_DYNAMIC_TAG: u64 = 0x465f4454_565f4459;
/// TCB layout (FS-relative):
///   [0..8)   self-pointer (TP)
///   [8..16)  reserved
///   [16..24) DTV pointer (points to the DTV table at TP + 24 or a grown
///            user-space table)
///
/// DTV table (at the address stored in TCB[16..24)):
///   dynamically sized array of thread-relative TLS block offsets.
///
/// Publish a kernel-approved module offset into the current thread's DTV.
pub(crate) fn set_module_offset(id: u64, offset: i64) {
    let index = match usize::try_from(id) {
        Ok(value) => value,
        Err(_) => return,
    };
    let _ = ensure_dtv_capacity(index.saturating_add(1));
    if let Some((dtv, capacity)) = dtv_ptr() {
        if index < capacity {
            unsafe {
                (*dtv.add(index)).store(offset, Ordering::Release);
            }
        }
    }
}

/// Retire a dynamic module from the current thread's DTV. The kernel rejects
/// future synchronization for an unregistered module in every thread.
pub(crate) fn clear_module_offset(id: u64) {
    let Ok(index) = usize::try_from(id) else {
        return;
    };
    if let Some((dtv, capacity)) = dtv_ptr() {
        if index < capacity {
            unsafe {
                (*dtv.add(index)).store(0, Ordering::Release);
            }
        }
    }
}

/// Return a pointer to the DTV table in the current thread's TCB, or `None`
/// if the DTV pointer has not been initialized (e.g. clone-created threads).
fn dtv_ptr() -> Option<(*mut AtomicI64, usize)> {
    let tp = current_tp() as *mut u8;
    if tp.is_null() {
        return None;
    }
    unsafe {
        let dtv_addr = tp.add(16) as *const u64;
        let ptr = ptr::read_unaligned(dtv_addr) as *mut AtomicI64;
        let capacity = ptr::read_unaligned(tp.add(24) as *const u64) as usize;
        if ptr.is_null() || capacity == 0 {
            None
        } else {
            Some((ptr, capacity))
        }
    }
}

/// Grow the current thread's DTV without moving its Variant-II TLS blocks.
/// The initial DTV is embedded in the bootstrap TLS mapping; subsequent
/// tables are private anonymous mappings and are reclaimed on replacement.
fn ensure_dtv_capacity(required: usize) -> bool {
    if required == 0 {
        return true;
    }
    let tp = current_tp() as *mut u8;
    if tp.is_null() {
        return false;
    }
    let (old, old_capacity, old_dynamic) = unsafe {
        let old = ptr::read_unaligned(tp.add(16) as *const u64) as *mut AtomicI64;
        let capacity = ptr::read_unaligned(tp.add(24) as *const u64) as usize;
        let tag = ptr::read_unaligned(tp.add(8) as *const u64);
        (old, capacity, tag == DTV_DYNAMIC_TAG)
    };
    if !old.is_null() && old_capacity >= required {
        return true;
    }
    let capacity = required
        .checked_next_power_of_two()
        .unwrap_or(required)
        .max(4);
    let bytes = match capacity.checked_mul(core::mem::size_of::<AtomicI64>()) {
        Some(bytes) => bytes,
        None => return false,
    };
    let mapping = os::mmap(bytes);
    if mapping <= 0 {
        return false;
    }
    let new_dtv = mapping as u64 as *mut AtomicI64;
    for index in 0..capacity {
        unsafe {
            let value = if !old.is_null() && index < old_capacity {
                (*old.add(index)).load(Ordering::Acquire)
            } else {
                0
            };
            ptr::write(new_dtv.add(index), AtomicI64::new(value));
        }
    }
    unsafe {
        ptr::write_unaligned(tp.add(16) as *mut u64, new_dtv as u64);
        ptr::write_unaligned(tp.add(24) as *mut u64, capacity as u64);
        ptr::write_unaligned(tp.add(8) as *mut u64, DTV_DYNAMIC_TAG);
    }
    if old_dynamic && !old.is_null() && old_capacity != 0 {
        let _ = os::munmap(
            old as u64,
            old_capacity.saturating_mul(core::mem::size_of::<AtomicI64>()),
        );
    }
    true
}

/// The General-dynamic `tls_index` argument passed to `__tls_get_addr`.
#[repr(C)]
struct TlsIndex {
    ti_module: u64,
    ti_offset: u64,
}

/// x86_64 TLSDESC resolver argument. The loader owns this allocation in its
/// descriptor registry and releases it together with the owning image.
#[repr(C)]
pub(crate) struct TlsDescArg {
    pub(crate) module: u64,
    pub(crate) offset: i64,
}

/// x86_64 TLSDESC ABI entry point. The descriptor call expects a TP-relative
/// result in RAX; the call site combines it with the current thread pointer.
#[no_mangle]
pub extern "C" fn __dynlinker_tlsdesc_resolver(arg: *const TlsDescArg) -> u64 {
    if arg.is_null() {
        return 0;
    }
    let arg = unsafe { &*arg };
    (module_offset(arg.module) as i128 + arg.offset as i128) as i64 as u64
}

/// Read the current thread pointer (TP) through the architecture-neutral
/// process ABI. The kernel owns FS-base state and validates the output buffer.
fn current_tp() -> *mut u8 {
    let mut tp = 0u64;
    if os::arch_get_fs(&mut tp) == 0 {
        tp as *mut u8
    } else {
        ptr::null_mut()
    }
}

/// Resolve a module ID to its thread-relative TLS block offset.
/// The DTV is a per-thread cache; a missing entry is filled from the
/// kernel-owned process TLS table once.
fn module_offset(module: u64) -> i64 {
    let index = match usize::try_from(module) {
        Ok(value) => value,
        Err(_) => return 0,
    };
    let old_capacity = dtv_ptr().map(|(_, capacity)| capacity).unwrap_or(0);
    let needs_kernel_sync = index >= old_capacity;
    if !ensure_dtv_capacity(index.saturating_add(1)) {
        return 0;
    }
    if let Some((dtv, capacity)) = dtv_ptr() {
        if index < capacity {
            if needs_kernel_sync {
                let offset = os::rtld_tls_module_offset(module);
                if offset != 0 {
                    unsafe {
                        (*dtv.add(index)).store(offset, Ordering::Release);
                    }
                }
                return offset;
            }
            let current = unsafe { (*dtv.add(index)).load(Ordering::Acquire) };
            if current != 0 {
                return current;
            }
            return 0;
        }
    }
    0
}

/// General-dynamic TLS entry point. Returns the address of the named TLS
/// variable within the current thread's TLS block.
#[no_mangle]
pub unsafe extern "C" fn __tls_get_addr(ti: *const TlsIndex) -> *mut u8 {
    if ti.is_null() {
        return ptr::null_mut();
    }
    let tp = current_tp() as isize;
    if tp == 0 {
        return ptr::null_mut();
    }
    (tp + module_offset((*ti).ti_module) as isize + (*ti).ti_offset as isize) as *mut u8
}

pub(crate) struct Manager;

impl Manager {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) fn register(&mut self, _image: &Image) {}

    /// x86_64 Variant II: module TLS blocks precede the thread pointer and
    /// FS points at the TCB. R_X86_64_TPOFF64 therefore receives a negative
    /// offset from FS/TP to the symbol's TLS storage.
    ///
    /// The TCB is extended to 32 bytes and includes a DTV pointer at offset 16
    /// pointing to an image-count-sized DTV table allocated immediately after
    /// the TCB. Threads created before a later expansion synchronize missing
    /// module entries from the kernel-owned TLS table.
    pub(crate) fn install_initial(&self, images: &mut [Image]) -> bool {
        let mut tls_bytes = 0usize;
        for image in images.iter() {
            if image.tls_memsz == 0 {
                continue;
            }
            if image.tls_filesz > image.tls_memsz || !image.tls_align.is_power_of_two() {
                return false;
            }
            let align = image.tls_align.max(8) as usize;
            tls_bytes = (tls_bytes + align - 1) & !(align - 1);
            tls_bytes = match tls_bytes.checked_add(image.tls_memsz as usize) {
                Some(v) => v,
                None => return false,
            };
        }
        if tls_bytes == 0 {
            // A process without PT_TLS must keep the kernel-provided FS base
            // untouched. In particular, do not make dtv_ptr dereference
            // address 16 from a null thread pointer.
            return true;
        }

        // Allocate space for a private growth window, TLS blocks, TCB, and DTV.
        let module_count = images.len();
        let dtv_bytes = match module_count.checked_mul(core::mem::size_of::<AtomicI64>()) {
            Some(value) => value,
            None => return false,
        };
        let total = match TLS_GROW_RESERVE
            .checked_add(tls_bytes)
            .and_then(|value| value.checked_add(TCB_BYTES))
            .and_then(|value| value.checked_add(dtv_bytes))
        {
            Some(value) => value,
            None => return false,
        };
        let base = os::mmap(total);
        if base <= 0 || (base as u64) & 0xfff != 0 {
            return false;
        }
        let base = base as u64;
        let tls_base = base + TLS_GROW_RESERVE as u64;
        let tp = tls_base + tls_bytes as u64;
        let dtv_start = tp + TCB_BYTES as u64;
        diagnostic::report_hex(b" total=0x", total as u64);
        diagnostic::report_hex(b" tls=0x", tls_base);
        diagnostic::report_hex(b" tp=0x", tp);
        diagnostic::report_hex(b" dtv=0x", dtv_start);
        diagnostic::report(b"\n");

        // Write TCB self-pointer, reserved field, and DTV pointer.
        unsafe {
            ptr::write_unaligned(tp as *mut u64, tp);
            ptr::write_unaligned((tp + 8) as *mut u64, 0);
            ptr::write_unaligned((tp + 16) as *mut u64, dtv_start);
            ptr::write_unaligned((tp + 24) as *mut u64, module_count as u64);
        }

        let mut cursor = 0usize;
        for image in images.iter_mut() {
            if image.tls_memsz == 0 {
                continue;
            }
            if image.tls_filesz > image.tls_memsz
                || !image.contains(image.tls_init, image.tls_filesz)
            {
                diagnostic::report(b"[dynlinker] TLS source outside image id=0x");
                diagnostic::report_u64(b"", image.id.as_u64());
                diagnostic::report(b" source=0x");
                diagnostic::report_u64(b"", image.tls_init);
                diagnostic::report(b" filesz=0x");
                diagnostic::report_u64(b"", image.tls_filesz);
                diagnostic::report(b" image=[0x");
                diagnostic::report_u64(b"", image.start);
                diagnostic::report(b",0x");
                diagnostic::report_u64(b"", image.end);
                diagnostic::report(b"]\n");
                return false;
            }
            let align = image.tls_align.max(8) as usize;
            cursor = (cursor + align - 1) & !(align - 1);
            let dst = tls_base + cursor as u64;
            unsafe {
                ptr::copy_nonoverlapping(
                    image.tls_init as *const u8,
                    dst as *mut u8,
                    image.tls_filesz as usize,
                );
                ptr::write_bytes(
                    (dst + image.tls_filesz) as *mut u8,
                    0,
                    (image.tls_memsz - image.tls_filesz) as usize,
                );
            }
            image.tls_offset = dst as i64 - tp as i64;
            unsafe {
                let dtv_entry = dtv_start as *mut AtomicI64;
                ptr::write_unaligned(
                    dtv_entry.add(image.id.as_u64() as usize),
                    AtomicI64::new(image.tls_offset),
                );
            }
            cursor += image.tls_memsz as usize;
        }
        // set_module_offset updates the current thread's DTV via FS:0.  FS
        // cannot be read until the TCB is installed, otherwise a loader
        // whose kernel-provided FS base is zero faults on address zero.
        if os::arch_set_fs(tp) != 0 {
            return false;
        }
        for image in images.iter() {
            if image.tls_memsz != 0 {
                set_module_offset(image.id.as_u64(), image.tls_offset);
            }
        }
        true
    }
}
