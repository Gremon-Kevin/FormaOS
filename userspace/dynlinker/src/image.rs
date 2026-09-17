use alloc::{boxed::Box, vec::Vec};
use core::{mem, ptr};

use crate::{
    diagnostic,
    error::{LinkError, LinkResult},
};
use libos as os;

use crate::socache::PackedImage;
use crate::types::{Elf64Hdr, Image, Phdr, EM_X86_64, ET_DYN, PF_W, PT_LOAD};

/// Loader input budgets bound untrusted ELF metadata before allocating.
const MAX_PROGRAM_HEADERS: usize = 4096;

fn load_fail(stage: &[u8]) -> LinkError {
    let _ = os::write(2, b"[dynlinker] image load failed: ");
    let _ = os::write(2, stage);
    let _ = os::write(2, b"\n");
    LinkError::with_detail(b"image load failed: ", stage)
}

#[inline]
fn load_trace(stage: &[u8]) {
    if !crate::diagnostic::debug_enabled() {
        return;
    }
    let _ = os::write(2, stage);
    let _ = os::write(2, b"\n");
}

const PAGE_SIZE: u64 = 4096;

fn shared_system_page_eligible(phdrs: &[Phdr], file_page: u64, virtual_page: u64) -> bool {
    let page_end = match file_page.checked_add(PAGE_SIZE) {
        Some(end) => end,
        None => return false,
    };
    let virtual_end = match virtual_page.checked_add(PAGE_SIZE) {
        Some(end) => end,
        None => return false,
    };
    let mut covered = false;
    for ph in phdrs.iter().filter(|ph| ph.typ == PT_LOAD) {
        let Some(file_end) = ph.off.checked_add(ph.filesz) else {
            return false;
        };
        let Some(virtual_end_of_segment) = ph.va.checked_add(ph.memsz) else {
            return false;
        };
        // A file page can be clean while another segment contributes writable
        // bytes to the same virtual page.  Such a page is necessarily private.
        if ph.va < virtual_end && virtual_end_of_segment > virtual_page && ph.flags & PF_W != 0 {
            return false;
        }
        if ph.off < page_end && file_end > file_page {
            // A page shared with any writable PT_LOAD must remain private;
            // relocation, COPY, and TLS data are per-process state.
            if ph.flags & PF_W != 0 {
                return false;
            }
            if file_page >= ph.off && page_end <= file_end {
                covered = true;
            }
        }
    }
    covered
}

fn install_shared_system_pages(
    path: &[u8],
    base: u64,
    phdrs: &[Phdr],
    packed: Option<&PackedImage>,
) -> (usize, usize) {
    if !path.starts_with(b"/System/lib/") || !path.ends_with(&[0]) {
        return (0, 0);
    }
    // Shared-page installation is an optional startup optimization. For a
    // large metadata-heavy image, issuing one filesystem/frame-validation
    // syscall per read-only page is slower than retaining the already-copied
    // private pages. Keep the optimization bounded without changing loading
    // or validation semantics.
    const MAX_SHARED_OPT_BYTES: u64 = 2 * 1024 * 1024;
    if phdrs
        .iter()
        .any(|ph| ph.typ == PT_LOAD && ph.flags & PF_W == 0 && ph.filesz > MAX_SHARED_OPT_BYTES)
    {
        return (0, 0);
    }
    let mut installed = 0usize;
    let mut packed_installed = 0usize;
    for ph in phdrs
        .iter()
        .filter(|ph| ph.typ == PT_LOAD && ph.flags & PF_W == 0)
    {
        let Some(file_end) = ph.off.checked_add(ph.filesz) else {
            continue;
        };
        if ph.off % PAGE_SIZE != ph.va % PAGE_SIZE {
            continue;
        }
        let Some(first_file_page) = ph.off.checked_sub(ph.va % PAGE_SIZE) else {
            continue;
        };
        let Some(first_address) = base.checked_add(ph.va & !(PAGE_SIZE - 1)) else {
            continue;
        };
        let mut file_page = first_file_page;
        let mut address = first_address;
        while file_page
            .checked_add(PAGE_SIZE)
            .map_or(false, |end| end <= file_end)
        {
            if shared_system_page_eligible(phdrs, file_page, address - base) {
                // A failed cache attempt is deliberately invisible to normal
                // loading.  The private page already contains verified bytes.
                let packed_mapped = if let Some(packed) = packed {
                    if file_page >= packed.length {
                        false
                    } else if let Some(packed_page) = packed.offset.checked_add(file_page) {
                        os::rtld_map_shared_image_page(path, address, file_page, packed_page) == 0
                    } else {
                        false
                    }
                } else {
                    false
                };
                let regular_mapped = if packed_mapped {
                    false
                } else {
                    os::rtld_map_library_page(path, address, file_page) == 0
                };
                let mapped = packed_mapped || regular_mapped;
                if mapped {
                    installed += 1;
                    if packed_mapped {
                        packed_installed += 1;
                    }
                } else {
                    // The private copy already contains the verified page.
                    // Keep it and make the optimization failure observable.
                    diagnostic::report_hex(b" target=0x", address);
                    diagnostic::report(b"\n");
                }
            }
            let Some(next_file) = file_page.checked_add(PAGE_SIZE) else {
                break;
            };
            let Some(next_address) = address.checked_add(PAGE_SIZE) else {
                break;
            };
            file_page = next_file;
            address = next_address;
        }
    }
    (installed, packed_installed)
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    const INITIAL: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    const ROUND: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let blocks = (bytes.len() + 9 + 63) / 64;
    let mut state = INITIAL;
    for block_index in 0..blocks {
        let mut block = [0u8; 64];
        let start = block_index * 64;
        for (offset, byte) in block.iter_mut().enumerate() {
            let index = start + offset;
            *byte = if index < bytes.len() {
                bytes[index]
            } else if index == bytes.len() {
                0x80
            } else {
                0
            };
        }
        if block_index + 1 == blocks {
            block[56..].copy_from_slice(&bit_len.to_be_bytes());
        }
        let mut words = [0u32; 64];
        for index in 0..16 {
            words[index] = u32::from_be_bytes(block[index * 4..index * 4 + 4].try_into().unwrap());
        }
        for index in 16..64 {
            let x = words[index - 15];
            let y = words[index - 2];
            words[index] = (x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3))
                .wrapping_add(words[index - 16])
                .wrapping_add(y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10))
                .wrapping_add(words[index - 7]);
        }
        let mut working = state;
        for index in 0..64 {
            let [a, b, c, d, e, f, g, h] = working;
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choice)
                .wrapping_add(ROUND[index])
                .wrapping_add(words[index]);
            let temp2 = sum0.wrapping_add(majority);
            working = [
                temp1.wrapping_add(temp2),
                a,
                b,
                c,
                d.wrapping_add(temp1),
                e,
                f,
                g,
            ];
        }
        for (value, addend) in state.iter_mut().zip(working) {
            *value = value.wrapping_add(addend);
        }
    }
    let mut output = [0u8; 32];
    for (index, value) in state.iter().enumerate() {
        output[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    output
}

fn read_exact_at(fd: u32, offset: u64, mut dst: &mut [u8]) -> LinkResult<()> {
    if os::lseek(
        fd,
        i64::try_from(offset).map_err(|_| load_fail(b"file offset"))?,
        0,
    ) < 0
    {
        return Err(load_fail(b"seek"));
    }
    while !dst.is_empty() {
        let read = os::read(fd, dst);
        if read <= 0 {
            return Err(load_fail(b"read"));
        }
        let count = usize::try_from(read).map_err(|_| load_fail(b"read size"))?;
        dst = &mut dst[count..];
    }
    Ok(())
}

fn load_image_streaming(path: &[u8], packed: Option<&PackedImage>, allow_shared: bool) -> LinkResult<Box<Image>> {
    let fd = os::open(path, os::O_RDONLY);
    if fd < 0 {
        return Err(load_fail(b"open"));
    }
    let mut stat = os::FileStat::default();
    if os::fstat(fd as u32, &mut stat) < 0 {
        let _ = os::close(fd as u32);
        return Err(load_fail(b"stat"));
    }
    let size = usize::try_from(stat.size).map_err(|_| load_fail(b"file too large"))?;
    let mut header_bytes = [0u8; mem::size_of::<Elf64Hdr>()];
    read_exact_at(fd as u32, 0, &mut header_bytes)?;
    let header = unsafe { ptr::read_unaligned(header_bytes.as_ptr() as *const Elf64Hdr) };
    if header.ident[..4] != [0x7f, b'E', b'L', b'F']
        || header.ident[4] != 2
        || header.ident[5] != 1
        || header.ident[6] != 1
        || header.typ != ET_DYN
        || header.machine != EM_X86_64
        || header.ver != 1
        || header.ehsize as usize != mem::size_of::<Elf64Hdr>()
    {
        let _ = os::close(fd as u32);
        return Err(load_fail(b"header"));
    }
    let phoff = usize::try_from(header.phoff).map_err(|_| load_fail(b"program-headers"))?;
    let phnum = header.phnum as usize;
    let phent = header.phentsize as usize;
    let ph_bytes = phnum
        .checked_mul(phent)
        .ok_or_else(|| load_fail(b"program-headers"))?;
    if phnum == 0
        || phnum > MAX_PROGRAM_HEADERS
        || phent != mem::size_of::<Phdr>()
        || phoff.checked_add(ph_bytes).map_or(true, |end| end > size)
    {
        let _ = os::close(fd as u32);
        return Err(load_fail(b"program-headers"));
    }
    let mut raw_phdrs = Vec::new();
    raw_phdrs
        .try_reserve_exact(ph_bytes)
        .map_err(|_| load_fail(b"allocation"))?;
    raw_phdrs.resize(ph_bytes, 0);
    read_exact_at(fd as u32, header.phoff, &mut raw_phdrs)?;
    let phdrs: Vec<Phdr> = (0..phnum)
        .map(|index| unsafe {
            ptr::read_unaligned(raw_phdrs.as_ptr().add(index * phent) as *const Phdr)
        })
        .collect();
    let mut min = u64::MAX;
    let mut max = 0u64;
    for ph in phdrs.iter().filter(|ph| ph.typ == PT_LOAD) {
        if ph.filesz > ph.memsz
            || ph
                .off
                .checked_add(ph.filesz)
                .map_or(true, |end| end > size as u64)
            || ph.memsz == 0
            || ph.va.checked_add(ph.memsz).is_none()
        {
            let _ = os::close(fd as u32);
            return Err(load_fail(b"load-segment"));
        }
        min = min.min(ph.va & !0xfff);
        let end = ph
            .va
            .checked_add(ph.memsz)
            .and_then(|v| v.checked_add(0xfff))
            .ok_or_else(|| load_fail(b"load-segment"))?;
        max = max.max(end & !0xfff);
    }
    if min == u64::MAX || max <= min {
        let _ = os::close(fd as u32);
        return Err(load_fail(b"load-segment"));
    }
    let map_len = usize::try_from(max - min).map_err(|_| load_fail(b"address-layout"))?;
    let mapping = os::mmap(map_len);
    if mapping < 0 {
        let _ = os::close(fd as u32);
        return Err(load_fail(b"mmap"));
    }
    let map_start = mapping as u64;
    let base = match map_start.checked_sub(min) {
        Some(value) => value,
        None => {
            let _ = os::munmap(map_start, map_len);
            let _ = os::close(fd as u32);
            return Err(load_fail(b"address-layout"));
        }
    };
    // Keep the large I/O buffer off the loader stack. The dependency walk
    // keeps its Vec metadata in the caller frame, so a 32 KiB local buffer
    // can otherwise exhaust the small initial user stack.
    let mut chunk = alloc::vec![0u8; 32 * 1024];
    for ph in phdrs.iter().filter(|ph| ph.typ == PT_LOAD) {
        let destination = base
            .checked_add(ph.va)
            .ok_or_else(|| load_fail(b"address-layout"))?;
        if os::lseek(
            fd as u32,
            i64::try_from(ph.off).map_err(|_| load_fail(b"file offset"))?,
            0,
        ) < 0
        {
            let _ = os::munmap(map_start, map_len);
            let _ = os::close(fd as u32);
            return Err(load_fail(b"seek"));
        }
        let mut done = 0u64;
        while done < ph.filesz {
            let count = usize::try_from((ph.filesz - done).min(chunk.len() as u64)).unwrap();
            let mut read_total = 0usize;
            while read_total < count {
                let read = os::read(fd as u32, &mut chunk[read_total..count]);
                if read <= 0 {
                    let _ = os::munmap(map_start, map_len);
                    let _ = os::close(fd as u32);
                    return Err(load_fail(b"read"));
                }
                read_total += usize::try_from(read).map_err(|_| load_fail(b"read size"))?;
            }
            unsafe {
                ptr::copy_nonoverlapping(chunk.as_ptr(), (destination + done) as *mut u8, count);
            }
            done += count as u64;
        }
        if ph.memsz > ph.filesz {
            unsafe {
                ptr::write_bytes(
                    (destination + ph.filesz) as *mut u8,
                    0,
                    (ph.memsz - ph.filesz) as usize,
                );
            }
        }
    }
    let _ = os::close(fd as u32);
    let (shared_pages, packed_pages) = if allow_shared {
        install_shared_system_pages(path, base, &phdrs, packed)
    } else {
        (0, 0)
    };
    crate::diagnostic::report(b"
");
    if packed_pages != 0 && crate::diagnostic::debug_enabled() {
        let _ = os::write(2, b"[dynlinker] packed shared image: PASS\n");
    } else if shared_pages != 0 && crate::diagnostic::debug_enabled() {
        let _ = os::write(2, b"[dynlinker] shared library pages: PASS\n");
    }
    let mut image =
        Image::from_dynamic(base, &phdrs).ok_or_else(|| load_fail(b"dynamic-metadata"))?;
    if let Some(packed) = packed {
        if !packed.validate(&image) {
            return Err(load_fail(b"packed image metadata"));
        }
    }
    image.name = path[..path.len().saturating_sub(1)].to_vec();
    Ok(image)
}

fn load_image(
    path: &[u8],
    expected_digest: Option<[u8; 32]>,
    packed: Option<&PackedImage>,
    allow_shared: bool,
) -> LinkResult<Box<Image>> {
    if expected_digest.is_none() {
        return load_image_streaming(path, packed, allow_shared);
    }
    let fd = os::open(path, os::O_RDONLY);
    if fd < 0 {
        return Err(load_fail(b"open"));
    }
    load_trace(b"open complete");

    let mut stat = os::FileStat::default();
    if os::fstat(fd as u32, &mut stat) < 0 {
        let _ = os::close(fd as u32);
        return Err(load_fail(b"stat"));
    }
    load_trace(b"stat complete");
    let size = usize::try_from(stat.size).map_err(|_| load_fail(b"file too large"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| load_fail(b"allocation"))?;
    unsafe {
        bytes.set_len(size);
    }

    let mut offset = 0usize;
    while offset < size {
        let read = os::read(fd as u32, &mut bytes[offset..]);
        if read <= 0 {
            let _ = os::close(fd as u32);
            return Err(load_fail(b"read"));
        }
        offset += read as usize;
    }
    load_trace(b"read complete");
    let _ = os::close(fd as u32);
    load_trace(b"file read");

    // Direct filesystem loads have no trusted reference digest to compare
    // against. Avoid hashing the entire ELF in that case; verified cache
    // loads still perform the mandatory SHA-256 comparison.
    let digest = match expected_digest {
        Some(expected) => {
            let digest = sha256(&bytes);
            if expected != digest {
                return Err(load_fail(b"shared image digest mismatch"));
            }
            digest
        }
        None => [0; 32],
    };

    if size < mem::size_of::<Elf64Hdr>() {
        return Err(load_fail(b"short-header"));
    }
    let header = unsafe { ptr::read_unaligned(bytes.as_ptr() as *const Elf64Hdr) };
    if header.ident[..4] != [0x7f, b'E', b'L', b'F']
        || header.ident[4] != 2
        || header.ident[5] != 1
        || header.ident[6] != 1
        || header.typ != ET_DYN
        || header.machine != EM_X86_64
        || header.ver != 1
        || header.ehsize as usize != mem::size_of::<Elf64Hdr>()
    {
        return Err(load_fail(b"header"));
    }
    let phoff = usize::try_from(header.phoff).map_err(|_| load_fail(b"program-headers"))?;
    let phnum = header.phnum as usize;
    let phent = header.phentsize as usize;
    let ph_bytes = phnum
        .checked_mul(phent)
        .ok_or_else(|| load_fail(b"program-headers"))?;
    if phnum == 0
        || phnum > MAX_PROGRAM_HEADERS
        || phent != mem::size_of::<Phdr>()
        || phoff.checked_add(ph_bytes).map_or(true, |end| end > size)
    {
        return Err(load_fail(b"program-headers"));
    }

    let phdrs: Vec<Phdr> = (0..phnum)
        .map(|index| unsafe {
            ptr::read_unaligned(bytes.as_ptr().add(phoff + index * phent) as *const Phdr)
        })
        .collect();
    load_trace(b"headers parsed");
    let mut min = u64::MAX;
    let mut max = 0u64;
    for ph in phdrs.iter().filter(|ph| ph.typ == PT_LOAD) {
        if ph.filesz > ph.memsz
            || ph
                .off
                .checked_add(ph.filesz)
                .map_or(true, |end| end > size as u64)
            || ph.memsz == 0
            || ph.va.checked_add(ph.memsz).is_none()
        {
            return Err(load_fail(b"load-segment"));
        }
        min = min.min(ph.va & !0xfff);
        let end = ph
            .va
            .checked_add(ph.memsz)
            .and_then(|value| value.checked_add(0xfff))
            .ok_or_else(|| load_fail(b"load-segment"))?;
        max = max.max(end & !0xfff);
    }
    if min == u64::MAX || max <= min {
        return Err(load_fail(b"load-segment"));
    }
    let span = max
        .checked_sub(min)
        .ok_or_else(|| load_fail(b"address-layout"))?;
    let map_len = usize::try_from(span).map_err(|_| load_fail(b"address-layout"))?;
    let mapping = os::mmap(map_len);
    if mapping < 0 {
        return Err(load_fail(b"mmap"));
    }
    let map_start = mapping as u64;
    let base = match map_start.checked_sub(min) {
        Some(base) => base,
        None => {
            let _ = os::munmap(map_start, map_len);
            return Err(load_fail(b"address-layout"));
        }
    };
    for ph in phdrs.iter().filter(|ph| ph.typ == PT_LOAD) {
        let source = usize::try_from(ph.off).map_err(|_| load_fail(b"load-segment"))?;
        let file_size = usize::try_from(ph.filesz).map_err(|_| load_fail(b"load-segment"))?;
        let source_end = source
            .checked_add(file_size)
            .ok_or_else(|| load_fail(b"load-segment"))?;
        if source_end > bytes.len() {
            return Err(load_fail(b"load-segment"));
        }
        let destination = base
            .checked_add(ph.va)
            .ok_or_else(|| load_fail(b"address-layout"))?;
        let destination_end = destination
            .checked_add(ph.memsz)
            .ok_or_else(|| load_fail(b"address-layout"))?;
        let mapping_end = map_start
            .checked_add(map_len as u64)
            .ok_or_else(|| load_fail(b"address-layout"))?;
        if destination < map_start || destination_end > mapping_end {
            return Err(load_fail(b"address-layout"));
        }
        for index in 0..file_size {
            unsafe {
                let byte = ptr::read_volatile(bytes.as_ptr().add(source + index));
                ptr::write_volatile((destination as *mut u8).add(index), byte);
            }
        }
        if ph.memsz > ph.filesz {
            let mut zero = destination
                .checked_add(ph.filesz)
                .ok_or_else(|| load_fail(b"address-layout"))?;
            let mut remaining = usize::try_from(ph.memsz - ph.filesz)
                .map_err(|_| load_fail(b"load-segment"))?;
            while remaining != 0 {
                let count = remaining.min(4096);
                unsafe {
                    for index in 0..count {
                        ptr::write_volatile((zero as *mut u8).add(index), 0);
                    }
                }
                zero += count as u64;
                remaining -= count;
            }
        }
    }
    load_trace(b"segments copied");

    let (shared_pages, packed_pages) = if allow_shared {
        install_shared_system_pages(path, base, &phdrs, packed)
    } else {
        (0, 0)
    };
    if packed_pages != 0 && crate::diagnostic::debug_enabled() {
        let _ = os::write(2, b"[dynlinker] packed shared image: PASS\n");
    } else if shared_pages != 0 && crate::diagnostic::debug_enabled() {
        let _ = os::write(2, b"[dynlinker] shared library pages: PASS\n");
    }

    let mut image = match Image::from_dynamic(base, &phdrs) {
        Some(image) => image,
        None => {
            let _ = os::munmap(map_start, map_len);
            return Err(load_fail(b"dynamic-metadata"));
        }
    };
    if let Some(packed) = packed {
        if !packed.validate(&image) {
            let _ = os::munmap(map_start, map_len);
            return Err(load_fail(b"packed image metadata"));
        }
    }
    // The file was only an input to verification and PT_LOAD copying. Keep
    // the mapped image, not a second full-file allocation.
    image.digest = digest;
    image.name = path[..path.len().saturating_sub(1)].to_vec();
    Ok(image)
}

pub(crate) fn load(path: &[u8]) -> LinkResult<Box<Image>> {
    load_image(path, None, None, true)
        .map_err(|error| LinkError::with_detail(b"unable to load image: ", error.as_bytes()))
}

pub(crate) fn load_verified(path: &[u8], expected_digest: [u8; 32]) -> LinkResult<Box<Image>> {
    load_image(path, Some(expected_digest), None, true)
}

pub(crate) fn load_verified_untrusted(path: &[u8], expected_digest: [u8; 32]) -> LinkResult<Box<Image>> {
    load_image(path, Some(expected_digest), None, false)
}

pub(crate) fn load_packed(
    path: &[u8],
    expected_digest: [u8; 32],
    packed: &PackedImage,
) -> LinkResult<Box<Image>> {
    load_image(path, Some(expected_digest), Some(packed), true)
}

#[cfg(test)]
mod tests {
    use super::{sha256, shared_system_page_eligible};
    use crate::types::{Phdr, PF_W, PT_LOAD};

    #[test]
    fn shared_pages_exclude_writable_overlap() {
        let readonly = Phdr {
            typ: PT_LOAD,
            flags: 0,
            off: 0,
            va: 0,
            pa: 0,
            filesz: 8192,
            memsz: 8192,
            align: 4096,
        };
        let writable = Phdr {
            typ: PT_LOAD,
            flags: PF_W,
            off: 4096,
            va: 4096,
            pa: 0,
            filesz: 4096,
            memsz: 4096,
            align: 4096,
        };
        assert!(shared_system_page_eligible(&[readonly], 0, 0));
        assert!(!shared_system_page_eligible(
            &[readonly, writable],
            4096,
            4096
        ));
    }

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(
            sha256(b""),
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ]
        );
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
