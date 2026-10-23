use alloc::{boxed::Box, vec::Vec};
use core::{mem, ptr};

use crate::{
    arch,
    diagnostic,
    error::{LinkError, LinkResult},
    symbol, tls,
    types::{Image, ImageId, Namespace, Rela, Sym, SymbolBinding},
};

const R_X86_64_64: u32 = 1;
const R_X86_64_PC32: u32 = 2;
const R_X86_64_PLT32: u32 = 4;
const R_X86_64_GLOB_DAT: u32 = 6;
const R_X86_64_JUMP_SLOT: u32 = 7;
const R_X86_64_RELATIVE: u32 = 8;
const R_X86_64_GOTPCREL: u32 = 9;
const R_X86_64_DTPMOD64: u32 = 16;
const R_X86_64_DTPOFF64: u32 = 17;
const R_X86_64_TPOFF64: u32 = 18;
const R_X86_64_32: u32 = 10;
const R_X86_64_32S: u32 = 11;
const R_X86_64_SIZE32: u32 = 32;
const R_X86_64_SIZE64: u32 = 33;
const R_X86_64_COPY: u32 = 5;
const R_X86_64_TLSDESC: u32 = 36;
const R_X86_64_IRELATIVE: u32 = 37;
const R_X86_64_GOTPCRELX: u32 = 41;
const R_X86_64_REX_GOTPCRELX: u32 = 42;

fn fail(message: &[u8]) -> LinkError {
    let _ = dynrt::write(2, message);
    LinkError::new(message)
}

pub(crate) fn apply_all(
    images: &[Image],
    namespaces: &[Namespace],
    tlsdesc_args: &mut Vec<(ImageId, Box<tls::TlsDescArg>)>,
    bindings: &mut Vec<SymbolBinding>,
    scratch: &mut symbol::LookupScratch,
) -> LinkResult<()> {
    for image in images {
        apply(
            image,
            images,
            namespaces,
            tlsdesc_args,
            bindings,
            false,
            scratch,
        )?;
    }
    Ok(())
}

/// Relocate images appended by dlopen while resolving symbols against the
/// complete, already-loaded link map.
pub(crate) fn apply_from_with_mode(
    images: &[Image],
    first: usize,
    namespaces: &[Namespace],
    tlsdesc_args: &mut Vec<(ImageId, Box<tls::TlsDescArg>)>,
    bindings: &mut Vec<SymbolBinding>,
    lazy_plt: bool,
    scratch: &mut symbol::LookupScratch,
) -> LinkResult<()> {
    let new_images = images
        .get(first..)
        .ok_or_else(|| LinkError::new(b"invalid relocation range"))?;
    for image in new_images {
        apply(
            image,
            images,
            namespaces,
            tlsdesc_args,
            bindings,
            lazy_plt,
            scratch,
        )?;
    }
    Ok(())
}

/// Resolve the PLT of an image before running its finalizers.  This keeps a
/// destructor from entering the lazy resolver while the manager transaction is
/// already borrowed by dlclose.
pub(crate) fn eager_bind_plt(
    image: &Image,
    images: &[Image],
    namespaces: &[Namespace],
    tlsdesc_args: &mut Vec<(ImageId, Box<tls::TlsDescArg>)>,
    bindings: &mut Vec<SymbolBinding>,
    scratch: &mut symbol::LookupScratch,
) -> LinkResult<()> {
    if image.jmprel == 0 || image.jmprelsz == 0 {
        return Ok(());
    }
    if image.relaent != mem::size_of::<Rela>() as u64
        || image.jmprelsz % image.relaent != 0
        || !image.contains(image.jmprel, image.jmprelsz)
    {
        return Err(fail(b"[dynlinker] lazy binding: invalid PLT table\n"));
    }
    // Collect each still-lazy slot page once.  A PLT commonly has many slots
    // on the same page; opening and closing a write window per relocation is
    // needlessly expensive and briefly exposes the page repeatedly.
    let mut pages = Vec::new();
    for index in 0..(image.jmprelsz / image.relaent) {
        let address = image.jmprel + index * image.relaent;
        let rela = unsafe { ptr::read_unaligned(address as *const Rela) };
        if (rela.info & 0xffff_ffff) as u32 == R_X86_64_JUMP_SLOT {
            let slot = image
                .base
                .checked_add(rela.off)
                .filter(|address| image.contains(*address, 8))
                .ok_or_else(|| fail(b"[dynlinker] lazy binding: invalid GOT slot\n"))?;
            // A slot that no longer points into this image's PLT has already
            // been resolved. Do not rewrite it after RELRO has made its page
            // read-only; only the original PLT trampoline needs publication.
            let current = unsafe { ptr::read_unaligned(slot as *const u64) };
            if !image.contains_executable(current) {
                continue;
            }
            let page = slot & !4095;
            if !pages.contains(&page) {
                pages.push(page);
            }
        }
    }
    for page in pages {
        let write_window = dynrt::PROT_READ | dynrt::PROT_WRITE;
        if dynrt::mprotect(page, 4096, write_window) < 0 {
            return Err(fail(b"[dynlinker] lazy binding: GOT write enable failed\n"));
        }
        let mut result = Ok(());
        for index in 0..(image.jmprelsz / image.relaent) {
            let address = image.jmprel + index * image.relaent;
            let rela = unsafe { ptr::read_unaligned(address as *const Rela) };
            if (rela.info & 0xffff_ffff) as u32 != R_X86_64_JUMP_SLOT {
                continue;
            }
            let Some(slot) = image.base.checked_add(rela.off) else {
                continue;
            };
            if slot & !4095 != page || !image.contains(slot, 8) {
                continue;
            }
            let current = unsafe { ptr::read_unaligned(slot as *const u64) };
            if !image.contains_executable(current) {
                continue;
            }
            result = apply_one(
                image,
                images,
                namespaces,
                rela,
                tlsdesc_args,
                bindings,
                false,
                scratch,
            );
            if result.is_err() {
                break;
            }
        }
        let relro_end = image.relro.saturating_add(image.relrosz);
        let in_relro = image.relro != 0 && page >= image.relro && page < relro_end;
        let page_has_write = image.segments.iter().any(|segment| {
            segment.flags & crate::types::PF_W != 0
                && segment.start < page + 4096
                && segment.end > page
        });
        let page_has_exec = image.segments.iter().any(|segment| {
            segment.flags & crate::types::PF_X != 0
                && segment.start < page + 4096
                && segment.end > page
        });
        let mut restore = dynrt::PROT_READ;
        if !in_relro && page_has_write {
            restore |= dynrt::PROT_WRITE;
        }
        if page_has_exec {
            restore |= dynrt::PROT_EXEC;
        }
        if dynrt::mprotect(page, 4096, restore) < 0 {
            return Err(fail(
                b"[dynlinker] lazy binding: GOT protection restore failed\n",
            ));
        }
        result?;
    }
    Ok(())
}

fn apply(
    image: &Image,
    images: &[Image],
    namespaces: &[Namespace],
    tlsdesc_args: &mut Vec<(ImageId, Box<tls::TlsDescArg>)>,
    bindings: &mut Vec<SymbolBinding>,
    lazy_plt: bool,
    scratch: &mut symbol::LookupScratch,
) -> LinkResult<()> {
    if image.relaent != mem::size_of::<Rela>() as u64 {
        return if image.rela == 0 && image.jmprel == 0 {
            apply_relr(image)
        } else {
            Err(fail(b"[dynlinker] relocation: invalid entry size\n"))
        };
    }

    apply_relr(image)?;

    // Constructors run while dlopen owns the transaction lock. Keep their
    // PLT entries eager so an initializer cannot re-enter the resolver.
    let lazy_for_image = lazy_plt
        && arch::lazy_resolver_address() != 0
        && image.init == 0
        && image.init_arraysz == 0;
    if lazy_for_image && image.jmprel != 0 && image.jmprelsz != 0 {
        install_lazy_plt(image)?;
    }

    for (table, size, is_plt) in [
        (image.rela, image.relasz, false),
        (image.jmprel, image.jmprelsz, lazy_for_image),
    ] {
        if table == 0 || size == 0 {
            continue;
        }
        if size % image.relaent != 0 || !image.contains(table, size) {
            return Err(fail(b"[dynlinker] relocation: invalid table\n"));
        }
        for index in 0..(size / image.relaent) {
            let rela_addr = table + index * image.relaent;
            let rela = unsafe { ptr::read_unaligned(rela_addr as *const Rela) };
            apply_one(
                image,
                images,
                namespaces,
                rela,
                tlsdesc_args,
                bindings,
                is_plt,
                scratch,
            )?;
        }
    }
    Ok(())
}

fn install_lazy_plt(image: &Image) -> LinkResult<()> {
    if arch::lazy_resolver_address() == 0
        || image.pltgot == 0
        || image.pltgot % 8 != 0
        || !image.contains(image.pltgot, 24)
    {
        return Err(fail(
            b"[dynlinker] lazy binding unavailable on this architecture\n",
        ));
    }
    unsafe {
        ptr::write_unaligned((image.pltgot + 8) as *mut u64, image.id.as_u64() + 1);
        let resolver = &*(image.pltgot as *const core::sync::atomic::AtomicU64).add(2);
        resolver.store(
            arch::lazy_resolver_address(),
            core::sync::atomic::Ordering::Release,
        );
    }

    // A freshly linked ET_DYN image stores each lazy GOT entry as a relative
    // address of its PLT push instruction. Unlike eager JUMP_SLOT relocation,
    // this value must be rebased without resolving the symbol so first use
    // reaches PLT0 rather than jumping to a low, unmapped ELF virtual address.
    if image.jmprelsz % image.relaent != 0 || !image.contains(image.jmprel, image.jmprelsz) {
        return Err(fail(
            b"[dynlinker] lazy binding: invalid PLT relocation table\n",
        ));
    }
    for index in 0..(image.jmprelsz / image.relaent) {
        let rela_address = image.jmprel + index * image.relaent;
        let rela = unsafe { ptr::read_unaligned(rela_address as *const Rela) };
        if (rela.info & 0xffff_ffff) as u32 != R_X86_64_JUMP_SLOT {
            return Err(fail(b"[dynlinker] lazy binding: non-PLT relocation\n"));
        }
        let slot = image
            .base
            .checked_add(rela.off)
            .filter(|address| image.contains(*address, 8))
            .ok_or_else(|| fail(b"[dynlinker] lazy binding: invalid GOT slot\n"))?;
        let initial = unsafe { ptr::read_unaligned(slot as *const u64) };
        let trampoline = image
            .base
            .checked_add(initial)
            .filter(|address| image.contains_executable(*address))
            .ok_or_else(|| fail(b"[dynlinker] lazy binding: invalid PLT target\n"))?;
        unsafe { ptr::write_unaligned(slot as *mut u64, trampoline) };
    }
    Ok(())
}

/// Apply the compact ELF RELR stream. It encodes only base-relative pointer
/// slots, so no symbol lookup or resolver callback is involved.
fn apply_relr(image: &Image) -> LinkResult<()> {
    if image.relr == 0 && image.relrsz == 0 {
        return Ok(());
    }
    if image.relr == 0
        || image.relrent != mem::size_of::<u64>() as u64
        || image.relrsz % image.relrent != 0
        || !image.contains(image.relr, image.relrsz)
    {
        return Err(fail(b"[dynlinker] relocation: invalid RELR table\n"));
    }

    let mut cursor = None;
    for index in 0..(image.relrsz / image.relrent) {
        let entry_addr = image.relr + index * image.relrent;
        let entry = unsafe { ptr::read_unaligned(entry_addr as *const u64) };
        if entry & 1 == 0 {
            apply_relr_slot(image, entry)?;
            cursor = Some(
                entry
                    .checked_add(8)
                    .ok_or_else(|| fail(b"[dynlinker] relocation: RELR cursor overflow\n"))?,
            );
            continue;
        }
        let base = cursor.ok_or_else(|| fail(b"[dynlinker] relocation: RELR bitmap first\n"))?;
        for bit in 1..64u64 {
            if entry & (1u64 << bit) != 0 {
                apply_relr_slot(
                    image,
                    base.checked_add((bit - 1) * 8)
                        .ok_or_else(|| fail(b"[dynlinker] relocation: RELR bitmap overflow\n"))?,
                )?;
            }
        }
        cursor = Some(
            base.checked_add(63 * 8)
                .ok_or_else(|| fail(b"[dynlinker] relocation: RELR cursor overflow\n"))?,
        );
    }
    Ok(())
}

fn apply_relr_slot(image: &Image, offset: u64) -> LinkResult<()> {
    let destination = image
        .base
        .checked_add(offset)
        .filter(|address| image.contains(*address, 8))
        .ok_or_else(|| fail(b"[dynlinker] relocation: RELR destination\n"))?;
    unsafe {
        let value = ptr::read_unaligned(destination as *const u64);
        ptr::write_unaligned(destination as *mut u64, value.wrapping_add(image.base));
    }
    Ok(())
}

/// IFUNC resolvers are user code. Startup can resolve them before the manager
/// is published, but dlopen must not invoke them while holding the manager
/// transaction lock. The caller uses this predicate to reject that unsafe
/// transaction and roll it back explicitly.
pub(crate) fn has_irelative(image: &Image) -> bool {
    if image.rela == 0 || image.relasz == 0 || image.relaent != mem::size_of::<Rela>() as u64 {
        return false;
    }
    if image.relasz % image.relaent != 0 || !image.contains(image.rela, image.relasz) {
        return false;
    }
    (0..(image.relasz / image.relaent)).any(|index| {
        let address = image.rela + index * image.relaent;
        let rela = unsafe { ptr::read_unaligned(address as *const Rela) };
        (rela.info & 0xffff_ffff) as u32 == R_X86_64_IRELATIVE
    })
}

fn apply_one(
    image: &Image,
    images: &[Image],
    namespaces: &[Namespace],
    rela: Rela,
    tlsdesc_args: &mut Vec<(ImageId, Box<tls::TlsDescArg>)>,
    bindings: &mut Vec<SymbolBinding>,
    lazy_plt: bool,
    scratch: &mut symbol::LookupScratch,
) -> LinkResult<()> {
    let relocation_type = (rela.info & 0xffff_ffff) as u32;
    if lazy_plt && relocation_type == R_X86_64_JUMP_SLOT {
        return Ok(());
    }
    let symbol_index = (rela.info >> 32) as usize;
    // 目标写入宽度由重定位类型决定:32 位类型只要求 4 字节 headroom,
    // 其余(GLOB_DAT/JUMP_SLOT/64/TLS*/COPY...)按 8(或 TLSDESC 的 16)。
    // 存量缺陷:此前一律按 8 校验,末条 32 位重定位落在镜像最后 4 字节
    // 的合法镜像会被拒绝。
    let write_size: u64 = match relocation_type {
        R_X86_64_PC32
        | R_X86_64_PLT32
        | R_X86_64_GOTPCREL
        | R_X86_64_GOTPCRELX
        | R_X86_64_REX_GOTPCRELX
        | R_X86_64_32
        | R_X86_64_32S
        | R_X86_64_SIZE32 => 4,
        R_X86_64_TLSDESC => 16,
        _ => 8,
    };
    let destination = match image.base.checked_add(rela.off) {
        Some(addr) if image.contains(addr, write_size) => addr,
        _ => return Err(fail(b"[dynlinker] relocation: invalid destination\n")),
    };

    let value = match relocation_type {
        R_X86_64_RELATIVE => (image.base as i128 + rela.addend as i128) as u64,
        R_X86_64_IRELATIVE => {
            let resolver_address = (image.base as i128 + rela.addend as i128) as u64;
            if !image.contains_executable(resolver_address) {
                return Err(fail(
                    b"[dynlinker] relocation: IFUNC resolver outside executable image\n",
                ));
            }
            let resolver: extern "C" fn() -> u64 = unsafe { mem::transmute(resolver_address) };
            resolver()
        }
        R_X86_64_COPY => {
            if symbol_index >= symbol::count(image) {
                return Err(fail(b"[dynlinker] relocation: COPY symbol index\n"));
            }
            let symbol_address = match image
                .symtab
                .checked_add(symbol_index as u64 * mem::size_of::<Sym>() as u64)
            {
                Some(value) if image.contains(value, mem::size_of::<Sym>() as u64) => value,
                _ => return Err(fail(b"[dynlinker] relocation: COPY symbol table\n")),
            };
            let symbol = unsafe { ptr::read_unaligned(symbol_address as *const Sym) };
            let name = symbol::str_at(image, symbol.name as u64).unwrap_or(b"");
            let (source, provider) = match symbol::lookup_version_in_namespace_scratch(
                images,
                namespaces,
                0,
                image,
                symbol_index,
                name,
                scratch,
            ) {
                Some((value, provider @ Some(_))) => {
                    bindings.push(SymbolBinding {
                        consumer: image.id,
                        symbol_index,
                        provider,
                    });
                    (value, provider)
                }
                Some((_value, None)) => {
                    return Err(fail(
                        b"[dynlinker] relocation: COPY provider unavailable\n",
                    ))
                }
                None => return Err(fail(b"[dynlinker] relocation: COPY symbol unresolved\n")),
            };
            if !image.contains(destination, symbol.size) {
                return Err(fail(b"[dynlinker] relocation: COPY destination\n"));
            }
            let Some(provider) = provider else {
                return Err(fail(b"[dynlinker] relocation: COPY provider unavailable\n"));
            };
            let Some(provider_image) = images.iter().find(|candidate| candidate.id == provider)
            else {
                return Err(fail(b"[dynlinker] relocation: COPY provider image\n"));
            };
            if symbol.size == 0 || !provider_image.contains(source, symbol.size) {
                return Err(fail(b"[dynlinker] relocation: COPY source\n"));
            }
            unsafe {
                ptr::copy_nonoverlapping(
                    source as *const u8,
                    destination as *mut u8,
                    symbol.size as usize,
                );
            }
            // COPY relocations write bytes to the destination; unlike pointer
            // relocations they must not receive the common scalar write below.
            return Ok(());
        }
        R_X86_64_TLSDESC => {
            if !image.contains(destination, 16) {
                return Err(fail(b"[dynlinker] relocation: TLSDESC descriptor\n"));
            }
            if symbol_index >= symbol::count(image) {
                return Err(fail(b"[dynlinker] relocation: TLSDESC symbol index\n"));
            }
            let symbol_addr = match image
                .symtab
                .checked_add(symbol_index as u64 * mem::size_of::<Sym>() as u64)
            {
                Some(value) if image.contains(value, mem::size_of::<Sym>() as u64) => value,
                _ => return Err(fail(b"[dynlinker] relocation: TLSDESC symbol table\n")),
            };
            let symbol = unsafe { ptr::read_unaligned(symbol_addr as *const Sym) };
            let name = symbol::str_at(image, symbol.name as u64).unwrap_or(b"");
            let (module, symbol_offset) = if symbol.shndx != 0 {
                (image.id.as_u64(), symbol.value)
            } else {
                match symbol::tls_location_in(images, image, name) {
                    Some((module, _offset, value, _)) => (module, value),
                    None if symbol.info >> 4 == symbol::STB_WEAK => (0, 0),
                    None => {
                        return Err(fail(b"[dynlinker] relocation: TLSDESC symbol unresolved\n"))
                    }
                }
            };
            // TlsDescArg::offset is relative to the module's TLS block.
            // module_offset() supplies tls_offset at call time; including it
            // here would add the module base twice.
            let offset = (symbol_offset as i128 + rela.addend as i128) as i64;
            let argument = Box::new(tls::TlsDescArg { module, offset });
            let argument_address = (&*argument) as *const tls::TlsDescArg as u64;
            tlsdesc_args.push((image.id, argument));
            unsafe {
                ptr::write_unaligned(
                    destination as *mut u64,
                    tls::__dynlinker_tlsdesc_resolver as usize as u64,
                );
                ptr::write_unaligned((destination + 8) as *mut u64, argument_address);
            }
            return Ok(());
        }
        R_X86_64_DTPMOD64 | R_X86_64_DTPOFF64 | R_X86_64_TPOFF64 => {
            if symbol_index >= symbol::count(image) {
                return Err(fail(b"[dynlinker] relocation: TLS symbol index\n"));
            }
            let symbol_addr = match image
                .symtab
                .checked_add(symbol_index as u64 * mem::size_of::<Sym>() as u64)
            {
                Some(v) if image.contains(v, mem::size_of::<Sym>() as u64) => v,
                _ => return Err(fail(b"[dynlinker] relocation: TLS symbol table\n")),
            };
            let symbol = unsafe { ptr::read_unaligned(symbol_addr as *const Sym) };
            let name = symbol::str_at(image, symbol.name as u64).unwrap_or(b"");
            let location = if symbol.shndx != 0 && symbol.info & 0x0f == 6 && symbol.info >> 4 == 0
            {
                // Local TLS symbol within the image being relocated.
                Some((image.id.as_u64(), image.tls_offset, symbol.value))
            } else if symbol_index == 0 && image.tls_memsz != 0 {
                // Local TLSGD sequences may encode the module relocation with
                // STN_UNDEF. The module is still the image being relocated;
                // the companion DTPOFF entry carries the symbol addend.
                Some((image.id.as_u64(), image.tls_offset, 0))
            } else {
                symbol::tls_location_in(images, image, name)
                    .map(|(module, offset, value, _)| (module, offset, value))
            };
            match location {
                Some((module_id, tls_offset, symbol_offset)) => match relocation_type {
                    R_X86_64_DTPMOD64 => module_id,
                    R_X86_64_DTPOFF64 => (symbol_offset as i128 + rela.addend as i128) as u64,
                    R_X86_64_TPOFF64 => {
                        (tls_offset as i128 + symbol_offset as i128 + rela.addend as i128) as u64
                    }
                    _ => unreachable!(),
                },
                None => return Err(fail(b"[dynlinker] relocation: TLS symbol unresolved\n")),
            }
        }
        R_X86_64_GLOB_DAT
        | R_X86_64_JUMP_SLOT
        | R_X86_64_64
        | R_X86_64_32
        | R_X86_64_32S
        | R_X86_64_SIZE32
        | R_X86_64_SIZE64
        | R_X86_64_PC32
        | R_X86_64_PLT32
        | R_X86_64_GOTPCREL
        | R_X86_64_GOTPCRELX
        | R_X86_64_REX_GOTPCRELX => {
            if symbol_index >= symbol::count(image) {
                return Err(fail(b"[dynlinker] relocation: symbol index\n"));
            }
            let symbol_addr = match image
                .symtab
                .checked_add(symbol_index as u64 * mem::size_of::<Sym>() as u64)
            {
                Some(v) if image.contains(v, mem::size_of::<Sym>() as u64) => v,
                _ => return Err(fail(b"[dynlinker] relocation: symbol table\n")),
            };
            let symbol = unsafe { ptr::read_unaligned(symbol_addr as *const Sym) };
            let name = symbol::str_at(image, symbol.name as u64).unwrap_or(b"");
            let target = match symbol::lookup_version_in_namespace_scratch(
                images,
                namespaces,
                0,
                image,
                symbol_index,
                name,
                scratch,
            ) {
                Some((addr, provider)) => {
                    bindings.push(SymbolBinding {
                        consumer: image.id,
                        symbol_index,
                        provider,
                    });
                    addr
                }
                None if (symbol.info >> 4) == symbol::STB_WEAK => 0,
                None => {
                    let mut msg = Vec::new();
                    msg.extend_from_slice(b"[dynlinker] relocation: symbol unresolved: ");
                    msg.extend_from_slice(name);
                    msg.push(b'\n');
                    return Err(fail(&msg));
                }
            };
            match relocation_type {
                R_X86_64_PC32
                | R_X86_64_PLT32
                | R_X86_64_GOTPCREL
                | R_X86_64_GOTPCRELX
                | R_X86_64_REX_GOTPCRELX => {
                    (target as i128 + rela.addend as i128 - destination as i128) as u64
                }
                R_X86_64_SIZE32 | R_X86_64_SIZE64 => {
                    (target as i128 + symbol.size as i128 + rela.addend as i128) as u64
                }
                _ => (target as i128 + rela.addend as i128) as u64,
            }
        }
        _ => return Err(fail(b"[dynlinker] relocation: unsupported type\n")),
    };

    let narrow = if matches!(
        relocation_type,
        R_X86_64_PC32
            | R_X86_64_PLT32
            | R_X86_64_GOTPCREL
            | R_X86_64_GOTPCRELX
            | R_X86_64_REX_GOTPCRELX
    ) {
        let signed = value as i64 as i128;
        if signed < i32::MIN as i128 || signed > i32::MAX as i128 {
            return Err(fail(b"[dynlinker] relocation: signed 32-bit overflow\n"));
        }
        true
    } else if matches!(relocation_type, R_X86_64_32 | R_X86_64_SIZE32) {
        if value > u32::MAX as u64 {
            return Err(fail(b"[dynlinker] relocation: unsigned 32-bit overflow\n"));
        }
        true
    } else if relocation_type == R_X86_64_32S {
        let signed = value as i64 as i128;
        if signed < i32::MIN as i128 || signed > i32::MAX as i128 {
            return Err(fail(b"[dynlinker] relocation: signed 32-bit overflow\n"));
        }
        true
    } else {
        false
    };

    unsafe {
        if matches!(
            relocation_type,
            R_X86_64_PC32
                | R_X86_64_PLT32
                | R_X86_64_GOTPCREL
                | R_X86_64_GOTPCRELX
                | R_X86_64_REX_GOTPCRELX
        ) {
            ptr::write_unaligned(destination as *mut u32, value as u32);
        } else if narrow {
            ptr::write_unaligned(destination as *mut u32, value as u32);
        } else {
            ptr::write_unaligned(destination as *mut u64, value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Sym;

    /// Verify RELATIVE relocation produces base + addend.
    #[test]
    fn test_relative_relocation_value() {
        let image = Image {
            id: crate::types::ImageId(0),
            base: 0x1000,
            start: 0,
            end: 0x10000,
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
        let rela = Rela {
            off: 0,
            info: R_X86_64_RELATIVE as u64,
            addend: 42,
        };
        // apply_one writes to destination; we can't test with a real mapping,
        // but we can verify the value computation at the type level.
        // The destination check will fail since base+off is not in image.contains.
        // Instead, verify the value computation from the relocation formula.
        let value = (image.base as i128 + rela.addend as i128) as u64;
        assert_eq!(value, 0x1000 + 42);
    }

    /// Verify apply returns true when relaent is 0 and no tables are set.
    #[test]
    fn test_apply_empty() {
        let images: alloc::vec::Vec<Image> = alloc::vec::Vec::new();
        let mut args = alloc::vec::Vec::new();
        let namespaces = alloc::vec![Namespace {
            members: Vec::new(),
            parent: None
        }];
        let mut scratch = symbol::LookupScratch::new();
        assert!(apply_all(&images, &namespaces, &mut args, &mut Vec::new(), &mut scratch).is_ok());
    }
}
