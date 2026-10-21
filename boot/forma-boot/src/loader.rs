//! ELF64 kernel loader for the loader-neutral handoff.
//!
//! The kernel must be a relocatable `ET_DYN` image. The loader selects a
//! physical placement, copies loadable segments, and applies the relocations
//! required by a self-contained PIE kernel.

extern crate alloc;

use alloc::vec::Vec;
use uefi::boot::{AllocateType, MemoryType};
use uefi::fs::FileSystem;
use uefi::{CString16, Handle};

const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const DT_NULL: i64 = 0;
const DT_RELA: i64 = 7;
const DT_RELASZ: i64 = 8;
const DT_RELAENT: i64 = 9;
const R_X86_64_RELATIVE: u32 = 8;
const PAGE_SIZE: u64 = 4096;
const BOOTSTRAP_IDENTITY_LIMIT: u64 = 0x4000_0000;
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];

#[repr(C)]
#[derive(Clone, Copy)]
struct Elf64Hdr {
    ident: [u8; 16],
    typ: u16,
    machine: u16,
    version: u32,
    entry: u64,
    phoff: u64,
    shoff: u64,
    flags: u32,
    ehsize: u16,
    phentsize: u16,
    phnum: u16,
    shentsize: u16,
    shnum: u16,
    shstrndx: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Elf64Phdr {
    typ: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    paddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Elf64Dyn {
    tag: i64,
    val: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Elf64Rela {
    off: u64,
    info: u64,
    addend: i64,
}

pub struct LoadedKernel {
    pub entry: u64,
    pub phys_start: u64,
    pub phys_end: u64,
}

pub fn load_kernel(path: &[u8]) -> Result<LoadedKernel, &'static str> {
    let data = read_elf_file(uefi::boot::image_handle(), path)?;
    let header = parse_header(&data)?;
    let phdrs = parse_program_headers(&data, &header)?;
    let loads: Vec<&Elf64Phdr> = phdrs.iter().filter(|ph| ph.typ == PT_LOAD).collect();
    if loads.is_empty() {
        return Err("kernel has no PT_LOAD segments");
    }

    let link_base = loads.iter().map(|ph| ph.vaddr).min().unwrap_or(0) & !(PAGE_SIZE - 1);
    let link_end = loads
        .iter()
        .map(|ph| {
            ph.vaddr
                .checked_add(ph.memsz)
                .ok_or("PT_LOAD range overflow")
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .max()
        .unwrap_or(link_base);
    let link_end = align_up(link_end)?;
    if link_end <= link_base {
        return Err("invalid kernel load range");
    }
    let pages = ((link_end - link_base) / PAGE_SIZE) as usize;

    // The kernel installs its own bootstrap page tables immediately after
    // entry. Keep the image inside that identity-mapped handoff aperture;
    // higher memory becomes available through the sparse physical map later.
    let load_base = uefi::boot::allocate_pages(
        AllocateType::MaxAddress(BOOTSTRAP_IDENTITY_LIMIT - 1),
        MemoryType::LOADER_DATA,
        pages,
    )
    .map_err(|_| "cannot allocate PIE kernel")?
    .as_ptr() as u64;
    let bias = load_base as i64 - link_base as i64;

    for ph in &loads {
        let source_end = ph
            .offset
            .checked_add(ph.filesz)
            .ok_or("PT_LOAD file range overflow")?;
        if source_end > data.len() as u64 || ph.filesz > ph.memsz {
            return Err("invalid PT_LOAD segment");
        }
        let target = ph
            .vaddr
            .checked_add_signed(bias)
            .ok_or("PT_LOAD target overflow")?;
        let target_end = target
            .checked_add(ph.memsz)
            .ok_or("PT_LOAD target overflow")?;
        if target < load_base || target_end > load_base + (link_end - link_base) {
            return Err("PT_LOAD target outside allocated image");
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                data.as_ptr().add(ph.offset as usize),
                target as *mut u8,
                ph.filesz as usize,
            );
            core::ptr::write_bytes(
                (target as *mut u8).add(ph.filesz as usize),
                0,
                (ph.memsz - ph.filesz) as usize,
            );
        }
    }

    apply_relative_relocations(&data, &phdrs, bias, load_base, link_end - link_base)?;
    Ok(LoadedKernel {
        entry: header
            .entry
            .checked_add_signed(bias)
            .ok_or("entry overflow")?,
        phys_start: load_base,
        phys_end: load_base + (link_end - link_base),
    })
}

fn apply_relative_relocations(
    data: &[u8],
    phdrs: &[Elf64Phdr],
    bias: i64,
    base: u64,
    size: u64,
) -> Result<(), &'static str> {
    let dynamic = match phdrs.iter().find(|ph| ph.typ == PT_DYNAMIC) {
        Some(ph) => ph,
        None => return Ok(()),
    };
    let offset = vaddr_to_file_offset(phdrs, dynamic.vaddr).ok_or("invalid PT_DYNAMIC")?;
    let count = (dynamic.filesz / core::mem::size_of::<Elf64Dyn>() as u64) as usize;
    let entries = read_table::<Elf64Dyn>(data, offset, count)?;
    let mut rela = 0;
    let mut rela_size = 0;
    let mut rela_entry = 0;
    for entry in entries {
        match entry.tag {
            DT_NULL => break,
            DT_RELA => rela = entry.val,
            DT_RELASZ => rela_size = entry.val,
            DT_RELAENT => rela_entry = entry.val,
            _ => {}
        }
    }
    if rela_size == 0 {
        return Ok(());
    }
    if rela_entry == 0 {
        rela_entry = core::mem::size_of::<Elf64Rela>() as u64;
    }
    if rela_entry != core::mem::size_of::<Elf64Rela>() as u64 || rela_size % rela_entry != 0 {
        return Err("unsupported RELA entry size");
    }
    let offset = vaddr_to_file_offset(phdrs, rela).ok_or("invalid RELA table")?;
    let entries = read_table::<Elf64Rela>(data, offset, (rela_size / rela_entry) as usize)?;
    for entry in entries {
        if entry.info as u32 != R_X86_64_RELATIVE {
            return Err("unsupported PIE relocation");
        }
        let target = entry
            .off
            .checked_add_signed(bias)
            .ok_or("relocation target overflow")?;
        let end = target
            .checked_add(core::mem::size_of::<u64>() as u64)
            .ok_or("relocation target overflow")?;
        if target < base || end > base + size {
            return Err("relocation outside image");
        }
        let value = bias
            .checked_add(entry.addend)
            .ok_or("relocation value overflow")? as u64;
        unsafe {
            core::ptr::write_unaligned(target as *mut u64, value);
        }
    }
    Ok(())
}

fn read_elf_file(image: Handle, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let fs_handle = uefi::boot::get_image_file_system(image).map_err(|_| "cannot open ESP")?;
    let configured = core::str::from_utf8(bytes).map_err(|_| "kernel path is not UTF-8")?;
    let mut paths = Vec::new();
    paths.push(CString16::try_from(configured).map_err(|_| "invalid kernel path")?);
    // Configuration remains authoritative. These portable defaults make a
    // moved or partially upgraded ESP recoverable without loader rebuild.
    for fallback in [
        "\\EFI\\FormaOS\\kernel.elf",
        "\\EFI\\BOOT\\kernel.elf",
        "\\kernel.elf",
    ] {
        paths.push(CString16::try_from(fallback).map_err(|_| "invalid fallback path")?);
    }

    let mut fs = FileSystem::new(fs_handle);
    for path in paths {
        if let Ok(data) = fs.read(path.as_ref()) {
            return Ok(data);
        }
    }
    Err("cannot read kernel")
}

fn parse_header(data: &[u8]) -> Result<Elf64Hdr, &'static str> {
    let header = read_unaligned::<Elf64Hdr>(data, 0)?;
    if header.ident[..4] != ELF_MAGIC || header.ident[4] != 2 || header.machine != EM_X86_64 {
        return Err("kernel is not a 64-bit x86_64 ELF");
    }
    if header.typ != ET_DYN {
        return Err("kernel must be a PIE ET_DYN ELF");
    }
    if header.phnum == 0 || header.phentsize as usize != core::mem::size_of::<Elf64Phdr>() {
        return Err("invalid program header table");
    }
    Ok(header)
}

fn parse_program_headers(data: &[u8], header: &Elf64Hdr) -> Result<Vec<Elf64Phdr>, &'static str> {
    let mut result = Vec::with_capacity(header.phnum as usize);
    for index in 0..header.phnum as usize {
        let offset = header
            .phoff
            .checked_add((index * header.phentsize as usize) as u64)
            .ok_or("program header overflow")? as usize;
        result.push(read_unaligned(data, offset)?);
    }
    Ok(result)
}

fn vaddr_to_file_offset(phdrs: &[Elf64Phdr], vaddr: u64) -> Option<usize> {
    phdrs.iter().find_map(|ph| {
        (ph.typ == PT_LOAD && vaddr >= ph.vaddr && vaddr < ph.vaddr.checked_add(ph.filesz)?).then(
            || {
                ph.offset
                    .checked_add(vaddr - ph.vaddr)
                    .map(|value| value as usize)
            },
        )?
    })
}

fn read_table<T: Copy>(data: &[u8], offset: usize, count: usize) -> Result<Vec<T>, &'static str> {
    let size = core::mem::size_of::<T>();
    let end = offset
        .checked_add(count.checked_mul(size).ok_or("table overflow")?)
        .ok_or("table overflow")?;
    if end > data.len() {
        return Err("ELF table exceeds file");
    }
    (0..count)
        .map(|index| read_unaligned(data, offset + index * size))
        .collect()
}

fn read_unaligned<T: Copy>(data: &[u8], offset: usize) -> Result<T, &'static str> {
    let end = offset
        .checked_add(core::mem::size_of::<T>())
        .ok_or("ELF offset overflow")?;
    if end > data.len() {
        return Err("ELF data exceeds file");
    }
    Ok(unsafe { core::ptr::read_unaligned(data.as_ptr().add(offset) as *const T) })
}

fn align_up(value: u64) -> Result<u64, &'static str> {
    value
        .checked_add(PAGE_SIZE - 1)
        .map(|value| value & !(PAGE_SIZE - 1))
        .ok_or("address overflow")
}

/// 读取一个引导 .kmod 并整拷到 LOADER_DATA 页（MaxAddress 之下）。
/// 内核经 phys_win 消费镜像；内存图把这些页标为非可用，装载后不回收。
/// 返回 (物理基址, 文件字节数)。
pub fn load_kmod(name: &[u8]) -> Result<(u64, u64), &'static str> {
    let data = read_kmod_file(name)?;
    if data.is_empty() {
        return Err("kmod file is empty");
    }
    let pages = data.len().div_ceil(PAGE_SIZE as usize).max(1);
    let base = uefi::boot::allocate_pages(
        AllocateType::MaxAddress(BOOTSTRAP_IDENTITY_LIMIT - 1),
        MemoryType::LOADER_DATA,
        pages,
    )
    .map_err(|_| "cannot allocate kmod pages")?
    .as_ptr() as u64;
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), base as *mut u8, data.len());
    }
    Ok((base, data.len() as u64))
}

/// 与内核同源的目录回退链：\EFI\FormaOS\ → \EFI\BOOT\ → \。
/// .kmod 与 kernel.elf 同目录布局由 build.js 保证。
fn read_kmod_file(name: &[u8]) -> Result<Vec<u8>, &'static str> {
    let fs_handle = uefi::boot::get_image_file_system(uefi::boot::image_handle())
        .map_err(|_| "cannot open ESP")?;
    let name = core::str::from_utf8(name).map_err(|_| "kmod name is not UTF-8")?;
    let mut paths = Vec::new();
    for dir in ["\\EFI\\FormaOS\\", "\\EFI\\BOOT\\", "\\"] {
        let full = alloc::format!("{dir}{name}");
        if let Ok(p) = CString16::try_from(full.as_str()) {
            paths.push(p);
        }
    }
    let mut fs = FileSystem::new(fs_handle);
    for path in paths {
        if let Ok(data) = fs.read(path.as_ref()) {
            return Ok(data);
        }
    }
    Err("cannot read kmod")
}
