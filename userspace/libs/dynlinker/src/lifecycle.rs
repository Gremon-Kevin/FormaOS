use core::{mem, ptr};
use crate::os;

use crate::{
    error::{LinkError, LinkResult},
    diagnostic,
    symbol,
    types::{Image, PF_W, PF_X},
};

type InitFn = extern "C" fn();
type FrameFn = unsafe extern "C" fn(*const u8);
type FrameRangeFn = unsafe extern "C" fn(*const u8, usize, usize);
type ImageFinalizeFn = extern "C" fn(usize, usize) -> i32;

fn protect_range(start: u64, end: u64, prot: u32) -> LinkResult<()> {
    let length = usize::try_from(
        end.checked_sub(start)
            .ok_or_else(|| LinkError::new(b"mprotect range underflow"))?,
    )
    .map_err(|_| LinkError::new(b"mprotect range too large"))?;
    if length != 0 && os::mprotect(start, length, prot) < 0 {
        return Err(LinkError::new(b"mprotect failed"));
    }
    Ok(())
}

pub(crate) fn register_eh_frames(images: &[Image]) -> LinkResult<()> {
    let register_range_addr = symbol::lookup(images, b"__forma_register_frame_range");
    let register_range = register_range_addr
        .map(|address| unsafe { mem::transmute::<u64, FrameRangeFn>(address) });
    let register = match symbol::lookup(images, b"__register_frame") {
        Some(address) => unsafe { mem::transmute::<u64, FrameFn>(address) },
        None => return Ok(()),
    };
    for image in images {
        if image.eh_frame_hdr != 0 {
            unsafe {
                if let Some(register_range) = register_range {
                    register_range(
                        image.eh_frame_hdr as *const u8,
                        image.start as usize,
                        image.end as usize,
                    );
                } else {
                    register(image.eh_frame_hdr as *const u8);
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn deregister_eh_frame(image: &Image, images: &[Image]) -> LinkResult<()> {
    if image.eh_frame_hdr == 0 {
        return Ok(());
    }
    let address = symbol::lookup(images, b"__deregister_frame")
        .ok_or_else(|| LinkError::new(b"EH frame deregistration unavailable"))?;
    let deregister: FrameFn = unsafe { mem::transmute(address) };
    unsafe {
        deregister(image.eh_frame_hdr as *const u8);
    }
    Ok(())
}

pub(crate) fn finalize_image_callbacks(image: &Image, images: &[Image]) -> LinkResult<()> {
    let address = symbol::lookup(images, b"__forma_finalize_image")
        .ok_or_else(|| LinkError::new(b"image callback safety point unavailable"))?;
    let finalize: ImageFinalizeFn = unsafe { mem::transmute(address) };
    if finalize(image.start as usize, image.end as usize) < 0 {
        return Err(LinkError::with_status(
            -16,
            b"image callback is still executing",
        ));
    }
    Ok(())
}

pub(crate) fn run_initializers(images: &[Image]) -> LinkResult<()> {
    run_initializers_from(images, 0)
}

/// Constructors for a newly appended dependency closure. Dependencies are
/// appended after their owner, so reverse order initializes them first.
pub(crate) fn run_initializers_from(images: &[Image], first: usize) -> LinkResult<()> {
    let mut initialized = alloc::vec![false; images.len()];
    run_initializers_from_with_state(images, first, &mut initialized)
}

pub(crate) fn run_initializers_from_with_state(
    images: &[Image],
    first: usize,
    initialized: &mut [bool],
) -> LinkResult<()> {
    if initialized.len() < images.len() {
        return Err(LinkError::new(b"initializer state size mismatch"));
    }
    for index in (first..images.len()).rev() {
        let image = &images[index];
        call(image, image.init)?;
        initialized[index] = true;
        call_array(image, image.init_array, image.init_arraysz, false)?;
    }
    Ok(())
}

pub(crate) fn run_finalizers(images: &[Image]) -> LinkResult<()> {
    for image in images.iter().rev() {
        // A process is already terminating. Do not allocate an error object
        // after a destructor fault: continue the remaining cleanup instead.
        let _ = call_array(image, image.fini_array, image.fini_arraysz, true);
        let _ = call(image, image.fini);
    }
    Ok(())
}

/// Finish startup images at process exit. `libsystem` owns the process-wide
/// cxa registry, so its fini array must not be re-entered after dlclose has
/// already performed runtime-library teardown.
pub(crate) fn run_process_finalizers(images: &[Image]) -> LinkResult<()> {
    for image in images.iter().rev() {
        if image.soname == b"libsystem.so" || image.name.ends_with(b"/libsystem.so") {
            continue;
        }
        let _ = call_array(image, image.fini_array, image.fini_arraysz, true);
        let _ = call(image, image.fini);
    }
    Ok(())
}

pub(crate) fn run_finalizers_masked(images: &[Image], initialized: &[bool]) -> LinkResult<()> {
    for index in (0..images.len()).rev() {
        if initialized.get(index).copied().unwrap_or(false) {
            let image = &images[index];
            let _ = call_array(image, image.fini_array, image.fini_arraysz, true);
            let _ = call(image, image.fini);
        }
    }
    Ok(())
}

pub(crate) fn tighten_permissions(images: &[Image]) -> LinkResult<()> {
    tighten_permissions_from(images, 0)
}

pub(crate) fn tighten_permissions_from(images: &[Image], first: usize) -> LinkResult<()> {
    for image in images.get(first..).unwrap_or(&[]) {
        let mut boundaries = alloc::vec::Vec::new();
        for segment in &image.segments {
            if segment.end <= segment.start {
                return Err(LinkError::new(b"invalid load segment range"));
            }
            boundaries.push(segment.start & !4095);
            boundaries.push(
                segment
                    .end
                    .checked_add(4095)
                    .ok_or_else(|| LinkError::new(b"load segment address overflow"))?
                    & !4095,
            );
        }
        // PT_GNU_RELRO is page-granular at the protection boundary. Split
        // the permission runs there so the final pass can remove write access
        // from the fully covered RELRO pages instead of merely parsing it.
        let relro_end = image
            .relro
            .checked_add(image.relrosz)
            .ok_or_else(|| LinkError::new(b"RELRO range overflow"))?;
        if image.relro != 0 && relro_end > image.relro {
            boundaries.push(image.relro & !4095);
            boundaries.push(
                relro_end
                    .checked_add(4095)
                    .ok_or_else(|| LinkError::new(b"RELRO boundary overflow"))?
                    & !4095,
            );
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut run_start = None;
        let mut run_end = 0u64;
        let mut run_prot = 0u32;
        for window in boundaries.windows(2) {
            let page = window[0];
            let end = window[1];
            let flags = image
                .segments
                .iter()
                .filter(|segment| segment.start < end && segment.end > page)
                .fold(0, |flags, segment| flags | segment.flags);
            if flags == 0 {
                if let Some(start) = run_start.take() {
                    protect_range(start, run_end, run_prot)?;
                }
                continue;
            }
            let mut prot = os::PROT_READ;
            if flags & PF_W != 0 {
                prot |= os::PROT_WRITE;
            }
            if flags & PF_X != 0 {
                prot |= os::PROT_EXEC;
            }
            // Do not make a partial boundary page read-only: bytes outside
            // RELRO may still be writable. Normal ELF linkers align the end
            // of RELRO, so all interior pages receive full RELRO here.
            let relro_page_start = image.relro.saturating_add(4095) & !4095;
            let relro_page_end = relro_end & !4095;
            if image.relro != 0 && page >= relro_page_start && end <= relro_page_end {
                prot &= !os::PROT_WRITE;
            }
            if run_start == Some(page) && run_prot == prot {
                run_end = end;
            } else {
                if let Some(start) = run_start {
                    protect_range(start, run_end, run_prot)?;
                }
                run_start = Some(page);
                run_end = end;
                run_prot = prot;
            }
        }
        if let Some(start) = run_start {
            protect_range(start, run_end, run_prot)?;
        }
    }
    Ok(())
}

fn call(image: &Image, address: u64) -> LinkResult<()> {
    if address == 0 || address == u64::MAX {
        return Ok(());
    }
    if !image.contains_executable(address) {
        return Err(LinkError::new(
            b"lifecycle callback outside executable image",
        ));
    }
    let function: InitFn = unsafe { mem::transmute(address) };
    function();
    Ok(())
}

fn call_array(image: &Image, address: u64, bytes: u64, reverse: bool) -> LinkResult<()> {
    if address == 0 {
        return if bytes == 0 {
            Ok(())
        } else {
            Err(LinkError::new(b"missing lifecycle array"))
        };
    }
    if bytes % mem::size_of::<u64>() as u64 != 0 {
        return Err(LinkError::new(b"misaligned lifecycle array"));
    }
    if !image.contains(address, bytes) {
        return Err(LinkError::new(b"lifecycle array outside image"));
    }
    let count = bytes / mem::size_of::<u64>() as u64;
    for step in 0..count {
        let index = if reverse { count - step - 1 } else { step };
        let function = unsafe { ptr::read_unaligned((address + index * 8) as *const u64) };
        call(image, function)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Image, ImageId, LifecycleState, LoadSegment, PF_X};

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

    /// call() with address 0 should return true (no-op).
    #[test]
    fn test_call_zero_addr() {
        let image = image_empty();
        assert!(call(&image, 0).is_ok());
    }

    /// call() with a non-executable address should return false.
    #[test]
    fn test_call_non_executable() {
        let image = Image {
            // Non-executable segment (no PF_X flag).
            start: 0x1000,
            end: 0x2000,
            segments: alloc::vec![LoadSegment {
                start: 0x1000,
                end: 0x2000,
                flags: 0
            }],
            ..image_empty()
        };
        assert!(call(&image, 0x1800).is_err());
    }

    /// call_array with address=0 and bytes=0 returns true.
    #[test]
    fn test_call_array_zero_both() {
        let image = image_empty();
        assert!(call_array(&image, 0, 0, false).is_ok());
    }

    /// call_array with address=0 and bytes!=0 returns false.
    #[test]
    fn test_call_array_zero_addr_nonzero_size() {
        let image = image_empty();
        assert!(call_array(&image, 0, 8, false).is_err());
    }

    /// run_initializers_from_with_state with all-zero init functions
    /// succeeds and marks the image as initialized.
    #[test]
    fn test_init_initializers_empty() {
        let images = alloc::vec![image_empty()];
        let mut initialized = alloc::vec![false; images.len()];
        assert!(run_initializers_from_with_state(&images, 0, &mut initialized).is_ok());
        assert!(initialized[0]);
    }

    /// run_initializers_from_with_state fails when initialized is too short.
    #[test]
    fn test_init_initializers_short_mask() {
        let images = alloc::vec![image_empty(), image_empty()];
        let mut initialized = alloc::vec![false; 1]; // too short
        assert!(run_initializers_from_with_state(&images, 0, &mut initialized).is_err());
    }

    /// run_finalizers_masked with no initialized images is a no-op.
    #[test]
    fn test_finalizers_masked_empty() {
        let images = alloc::vec![image_empty()];
        let initialized = alloc::vec![false; images.len()];
        // Should not panic.
        assert!(run_finalizers_masked(&images, &initialized).is_ok());
    }

    /// run_finalizers on images with zero init/fini is a no-op.
    #[test]
    fn test_finalizers_empty() {
        let images = alloc::vec![image_empty()];
        // Should not panic.
        assert!(run_finalizers(&images).is_ok());
    }
}
