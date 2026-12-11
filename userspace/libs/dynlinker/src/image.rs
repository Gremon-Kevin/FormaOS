use alloc::{boxed::Box, vec::Vec};
use core::{mem, ptr};

use crate::{
    diagnostic,
    error::{LinkError, LinkResult},
};
use crate::os;

use crate::socache::{PackedImage, PackedStreamSource};
use crate::types::{Elf64Hdr, Image, Phdr, EM_X86_64, ET_DYN, PF_W, PT_DYNAMIC, PT_LOAD};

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
    packed_span: Option<(u64, u64)>,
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
            if !shared_system_page_eligible(phdrs, file_page, address - base) {
                file_page += PAGE_SIZE;
                address += PAGE_SIZE;
                continue;
            }
            // 连续合格页合成一段,一次批量 syscall(内核侧一次路径解析 +
            // 一次进程表锁)。失败回退:私有拷贝已含校验过的字节,不可见。
            let run_start_file = file_page;
            let run_start_addr = address;
            let mut run = 0usize;
            while file_page
                .checked_add(PAGE_SIZE)
                .map_or(false, |end| end <= file_end)
                && shared_system_page_eligible(phdrs, file_page, address - base)
            {
                file_page += PAGE_SIZE;
                address += PAGE_SIZE;
                run += 1;
            }
            let packed_page = packed_span.and_then(|(packed_offset, packed_length)| {
                packed_offset
                    .checked_add(run_start_file)
                    .filter(|start| {
                        start
                            .checked_add(run as u64 * PAGE_SIZE)
                            .map_or(false, |end| end <= packed_offset + packed_length)
                    })
            });
            // 批量安装返回实际安装数;未安装的页保留流式装载已写入的
            // 私有拷贝(绝不回滚),失败不可见。
            let mut shared_installed = 0usize;
            if let Some(start) = packed_page {
                let n = os::rtld_map_shared_image_pages(
                    path,
                    run_start_addr,
                    run_start_file,
                    start,
                    run as u64,
                );
                if n > 0 {
                    shared_installed = n as usize;
                    packed_installed += shared_installed;
                }
            }
            if shared_installed < run {
                let n = os::rtld_map_library_pages(
                    path,
                    run_start_addr + shared_installed as u64 * PAGE_SIZE,
                    run_start_file + shared_installed as u64 * PAGE_SIZE,
                    (run - shared_installed) as u64,
                );
                if n > 0 {
                    shared_installed += n as usize;
                }
            }
            installed += shared_installed;
        }
    }
    (installed, packed_installed)
}

/// 共享只读页预安装的运行时开关：默认开。内核在帧物理连续时用 2 MiB 大页
/// 一次装上 512 页，非连续区段回落 4 KiB 逐页；两种粒度都只装只读段，
/// 可写段仍私有拷贝。存在 /State/dynlinker.sharedpages.off 时关掉（对照实验）。
///
/// 注意：整机启动数字在这台机器上受宿主负载影响极大（同一配置实测 7.7–16.7 s），
/// 判断收益要看单次装载的 `stream load ms` / `shared preinstall ms`，
/// 不能看 WORKBENCH_AFTER_MS。
fn preinstall_readonly_shared_enabled() -> bool {
    static ENABLED: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
    match ENABLED.load(core::sync::atomic::Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let on = os::open(b"/State/dynlinker.sharedpages.off\0", os::O_RDONLY) < 0;
            ENABLED.store(
                if on { 1 } else { 2 },
                core::sync::atomic::Ordering::Relaxed,
            );
            on
        }
    }
}

/// 读之前先把只读段整页从内核共享页缓存映射进来（dyld shared cache 的
/// `__TEXT` 做法）：省掉把几十 MB 文本段按 32 KiB 逐笔 redoxfs 事务读进来再
/// 拷进私有的开销，而且这些页在所有进程间共享同一份物理内存。
///
/// 2026-12-08 记录：QEMU/TCG 上逐页装 4 KiB 共享 PTE 约 0.8 ms（24 MB 库
/// ≈ 6000 页 ≈ 4.8 s），比"匿名缺页 + 24 MB 拷贝"的 0.5 s 还慢；改成
/// 2 MiB 大页后一个 PDE 覆盖 512 页，整段十几笔 syscall 就装完，同时也把
/// redoxfs 的反复读盘整段省掉（共享页来自内核文件页缓存，跨进程复用）。
///
/// 返回每个 PT_LOAD 段被覆盖的 (段内起点, 长度)；未覆盖或映射失败的段仍旧
/// 走原来的读+拷贝，语义不变（共享页只是"跳过读"，不改变装载结果）。
fn install_readonly_pages_shared(
    path: &[u8],
    base: u64,
    phdrs: &[Phdr],
) -> Vec<Option<(u64, u64)>> {
    let mut covers: Vec<Option<(u64, u64)>> = alloc::vec![None; phdrs.len()];
    if !(path.starts_with(b"/System/lib/") && path.last() == Some(&0)) {
        return covers;
    }
    if !preinstall_readonly_shared_enabled() {
        return covers;
    }
    let start_ts = crate::diagnostic::now_ms();
    for (index, ph) in phdrs.iter().enumerate() {
        if ph.typ != PT_LOAD || ph.flags & PF_W != 0 || ph.filesz == 0 {
            continue;
        }
        if ph.off % PAGE_SIZE != ph.va % PAGE_SIZE {
            continue;
        }
        // 段首/段尾的残页不碰(可能和相邻段共用页),只取中间整页。
        let head = ph.va % PAGE_SIZE;
        let Some(first) = PAGE_SIZE.checked_sub(head) else { continue };
        if first >= ph.filesz {
            continue;
        }
        let Some(file_end) = ph.off.checked_add(ph.filesz) else { continue };
        // 只认一段连续合格页:共享页一旦映射进来,后续读循环就必须跳过这段,
        // 否则私有拷贝会写进共享帧,把别的进程的文本段改坏。
        let mut relative = first;
        let mut file_page = match ph.off.checked_add(first) {
            Some(value) => value,
            None => continue,
        };
        while file_page
            .checked_add(PAGE_SIZE)
            .map_or(false, |end| end <= file_end)
            && !shared_system_page_eligible(phdrs, file_page, ph.va + relative)
        {
            file_page += PAGE_SIZE;
            relative += PAGE_SIZE;
        }
        let run_start = relative;
        let mut run = 0u64;
        while file_page
            .checked_add(PAGE_SIZE)
            .map_or(false, |end| end <= file_end)
            && shared_system_page_eligible(phdrs, file_page, ph.va + run_start + run * PAGE_SIZE)
        {
            file_page += PAGE_SIZE;
            run += 1;
        }
        if run == 0 {
            continue;
        }
        let Some(address) = base
            .checked_add(ph.va)
            .and_then(|value| value.checked_add(run_start))
        else {
            continue;
        };
        // 内核批量上限 512 页/次(rtld_batch_validate),20 MB 的只读段因此
        // 拆成 10 笔;必须连续安装成一段,否则读循环无法用单一区间跳过。
        const BATCH_PAGES: u64 = 512;
        let mut installed = 0u64;
        let mut probe: i64 = -1;
        while installed < run {
            let batch = (run - installed).min(BATCH_PAGES);
            let n = os::rtld_map_library_pages(
                path,
                address + installed * PAGE_SIZE,
                ph.off + run_start + installed * PAGE_SIZE,
                batch,
            );
            if probe < 0 {
                probe = n as i64;
            }
            if n <= 0 {
                break;
            }
            let n = (n as u64).min(batch);
            installed += n;
            if n < batch {
                break;
            }
        }
        if crate::diagnostic::debug_enabled() {
            crate::diagnostic::report_u64(b"[dynlinker] shared probe n=", probe.max(0) as u64);
            crate::diagnostic::report_u64(b"[dynlinker] shared probe want pages=", run);
            crate::diagnostic::report_u64(b"[dynlinker] shared probe got pages=", installed);
        }
        if installed == 0 {
            continue;
        }
        covers[index] = Some((run_start, installed * PAGE_SIZE));
    }
    if crate::diagnostic::debug_enabled() {
        crate::diagnostic::report_ms(
            b"[dynlinker] shared preinstall ms=",
            crate::diagnostic::now_ms().saturating_sub(start_ts),
        );
    }
    covers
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

/// 定位 + 重试:并发 exec 的多进程同时流式读盘时,曾观察到 seek 间歇
/// 失败;重试 3 次(1ms 间隔)吸收瞬态,最终失败带 errno 诊断。
fn seek_at(fd: u32, offset: u64) -> LinkResult<()> {
    let off = i64::try_from(offset).map_err(|_| load_fail(b"file offset"))?;
    let mut last = 0i64;
    for attempt in 0..3 {
        last = os::lseek(fd, off, 0);
        if last >= 0 {
            return Ok(());
        }
        if attempt + 1 < 3 {
            let req = os::Timespec { tv_sec: 0, tv_nsec: 1_000_000 };
            let _ = os::nanosleep(&req);
        }
    }
    crate::diagnostic::report_u64(b"[dynlinker] seek errno=-", (-(last)) as u64);
    Err(load_fail(b"seek"))
}

fn read_exact_at(fd: u32, offset: u64, mut dst: &mut [u8]) -> LinkResult<()> {
    seek_at(fd, offset)?;
    while !dst.is_empty() {
        let read = os::read(fd, dst);
        if read <= 0 {
            read_diag(read, offset, dst.len());
            return Err(load_fail(b"read"));
        }
        let count = usize::try_from(read).map_err(|_| load_fail(b"read size"))?;
        dst = &mut dst[count..];
    }
    Ok(())
}

/// 读失败取证:负值=errno,0=位置处意外 EOF(读前先 seek,合法 EOF
/// 只在读整文件时出现)。供流式装载失败现场判定层。
fn read_diag(read: i32, offset: u64, want: usize) {
    if read < 0 {
        crate::diagnostic::report_u64(b"[dynlinker] read errno=-", (-(read as i64)) as u64);
    } else {
        crate::diagnostic::report(b"[dynlinker] read EOF");
    }
    crate::diagnostic::report_u64(b"[dynlinker] read off=", offset);
    crate::diagnostic::report_u64(b"[dynlinker] read want=", want as u64);
}

/// 取证:转储 64 字节 ELF 头(8×u64),一次失败现场即可看到实际读到的
/// 字节,判定"魔数对但字段错"还是"整段错误数据"。
fn dump_header(bytes: &[u8; core::mem::size_of::<Elf64Hdr>()]) {
    for chunk in bytes.chunks_exact(8) {
        crate::diagnostic::report(b"[dynlinker] hdr ");
        crate::diagnostic::report_u64(b"", u64::from_le_bytes(chunk.try_into().unwrap()));
    }
}

fn load_image_streaming(
    path: &[u8],
    packed: Option<PackedStreamSource>,
    allow_shared: bool,
) -> LinkResult<Box<Image>> {
    // 单文件流式装载:命中打包条目时整个装载只 open 一次
    // dynlinker.shared,以条目偏移为读写基准;未命中则 open 目标库本身
    // (基准 0)。两种来源的读序列与其余校验完全一致。
    // 注意:此处 io_base 是文件内 I/O 基准,与下方镜像映射基址 base
    // (map_start - min) 是两个东西,勿混用——曾因同名遮蔽把 seek 定位到
    // 映射基址+段偏移,读必然 EOF,闭包路径 100% 失败。
    let (fd, io_base, size) = match packed {
        Some(src) => {
            let fd = os::open(crate::socache::SHARED_IMAGE_PATH, os::O_RDONLY);
            if fd < 0 {
                return Err(load_fail(b"open"));
            }
            let mut stat = os::FileStat::default();
            if os::fstat(fd as u32, &mut stat) < 0 {
                let _ = os::close(fd as u32);
                return Err(load_fail(b"stat"));
            }
            let file_size = usize::try_from(stat.size).map_err(|_| load_fail(b"file too large"))?;
            let end = src
                .offset
                .checked_add(src.length)
                .ok_or_else(|| load_fail(b"packed span"))?;
            if end > file_size as u64 {
                let _ = os::close(fd as u32);
                return Err(load_fail(b"packed span"));
            }
            (fd, src.offset, src.length as usize)
        }
        None => {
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
            (fd, 0u64, size)
        }
    };
    let mut header_bytes = [0u8; mem::size_of::<Elf64Hdr>()];
    read_exact_at(fd as u32, io_base, &mut header_bytes)?;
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
        crate::diagnostic::report(path);
        dump_header(&header_bytes);
        crate::diagnostic::report_u64(b"[dynlinker] hdr io_base=", io_base);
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
    if let Err(e) = read_exact_at(fd as u32, io_base + header.phoff, &mut raw_phdrs) {
        crate::diagnostic::report(path);
        dump_header(&header_bytes);
        crate::diagnostic::report_u64(b"[dynlinker] hdr io_base=", io_base);
        return Err(e);
    }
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
            crate::diagnostic::report(path);
            dump_header(&header_bytes);
            crate::diagnostic::report_u64(b"[dynlinker] hdr io_base=", io_base);
            crate::diagnostic::report_u64(b"[dynlinker] hdr size=", size as u64);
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
    let load_ts = crate::diagnostic::now_ms();
    let base = match map_start.checked_sub(min) {
        Some(value) => value,
        None => {
            let _ = os::munmap(map_start, map_len);
            let _ = os::close(fd as u32);
            return Err(load_fail(b"address-layout"));
        }
    };
    // Keep the large I/O buffer off the loader stack. The dependency walk
    // keeps its Vec metadata in the caller frame, so a large local buffer
    // can otherwise exhaust the small initial user stack.
    // 128 KiB (2026-10-20): 内核 sys_read 单段上限 32 KiB、每段一笔
    // redoxfs 全价事务——128 KiB 分块 = 4 笔事务,此前 32 KiB 分块在
    // 4 KiB 分段内核下要 32 笔。字节更少省不了多少,交易数是唯一杠杆。
    let mut chunk = alloc::vec![0u8; 128 * 1024];
    // 只读段整页先从内核共享页缓存映射进来（见 install_readonly_pages_shared）：
    // 24 MB 的 libobjectui_core.so 只需要几个 syscall 就把 .text 装好，剩下的
    // 可写段、段首页/尾页、映射失败的区间照旧按 128 KiB 分块读。
    let covers = if allow_shared {
        install_readonly_pages_shared(path, base, &phdrs)
    } else {
        alloc::vec![None; phdrs.len()]
    };
    let mut shared_bytes = 0u64;
    for (index, ph) in phdrs.iter().enumerate().filter(|(_, ph)| ph.typ == PT_LOAD) {
        let destination = base
            .checked_add(ph.va)
            .ok_or_else(|| load_fail(b"address-layout"))?;
        let cover = covers.get(index).copied().flatten();
        if let Some((_, length)) = cover {
            shared_bytes += length;
        }
        let spans: [(u64, u64); 2] = match cover {
            Some((start, length)) => [(0, start), (start + length, ph.filesz)],
            None => [(0, ph.filesz), (0, 0)],
        };
        for (span_start, span_end) in spans {
            if span_end <= span_start {
                continue;
            }
            if seek_at(fd as u32, io_base + ph.off + span_start).is_err() {
                let _ = os::munmap(map_start, map_len);
                let _ = os::close(fd as u32);
                return Err(load_fail(b"seek"));
            }
            let mut done = span_start;
            while done < span_end {
                let count = usize::try_from((span_end - done).min(chunk.len() as u64)).unwrap();
                let mut read_total = 0usize;
                while read_total < count {
                    let read = os::read(fd as u32, &mut chunk[read_total..count]);
                    if read <= 0 {
                        read_diag(
                            read,
                            io_base + ph.off + done + read_total as u64,
                            count - read_total,
                        );
                        let _ = os::munmap(map_start, map_len);
                        let _ = os::close(fd as u32);
                        return Err(load_fail(b"read"));
                    }
                    read_total += usize::try_from(read).map_err(|_| load_fail(b"read size"))?;
                }
                unsafe {
                    ptr::copy_nonoverlapping(
                        chunk.as_ptr(),
                        (destination + done) as *mut u8,
                        count,
                    );
                }
                done += count as u64;
            }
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
    if shared_bytes != 0 {
        crate::diagnostic::report_u64(b"[dynlinker] shared readonly bytes=", shared_bytes);
    }
    // 已经整页共享过的只读段不再重复安装；走的是兜底（例如超过 2 MB 的段
    // 在旧路径里被跳过），保持原来的语义。
    let (shared_pages, packed_pages) = if allow_shared && shared_bytes == 0 {
        install_shared_system_pages(path, base, &phdrs, packed.map(|p| (p.offset, p.length)))
    } else {
        (0, 0)
    };
    let mut image = match Image::from_dynamic(base, &phdrs) {
        Some(image) => image,
        None => {
            // 取证:phdr 表内容已错(头/表读取"成功")——转储全部段描述,
            // 判定打开的是错误文件还是表数据中途损坏。
            crate::diagnostic::report(path);
            crate::diagnostic::report_u64(b"[dynlinker] phdrs n=", phdrs.len() as u64);
            for ph in &phdrs {
                crate::diagnostic::report_u64(b"[dynlinker] ph type=", ph.typ as u64);
                crate::diagnostic::report_u64(b"[dynlinker] ph flags=", ph.flags as u64);
                crate::diagnostic::report_u64(b"[dynlinker] ph off=", ph.off);
                crate::diagnostic::report_u64(b"[dynlinker] ph filesz=", ph.filesz);
                crate::diagnostic::report_u64(b"[dynlinker] ph va=", ph.va);
                crate::diagnostic::report_u64(b"[dynlinker] ph memsz=", ph.memsz);
            }
            // dynamic 段实际内容:全零=页没拷到;垃圾=内容被覆盖。
            if let Some(dp) = phdrs.iter().find(|p| p.typ == PT_DYNAMIC) {
                crate::diagnostic::report_u64(b"[dynlinker] dyn va=", dp.va);
                for step in 0..4u64 {
                    let entry = unsafe {
                        core::ptr::read_unaligned((base + dp.va + step * 16) as *const u64)
                    };
                    crate::diagnostic::report_u64(b"[dynlinker] dyn tag=", entry);
                    let val = unsafe {
                        core::ptr::read_unaligned((base + dp.va + step * 16 + 8) as *const u64)
                    };
                    crate::diagnostic::report_u64(b"[dynlinker] dyn val=", val);
                }
            }
            return Err(load_fail(b"dynamic-metadata"));
        }
    };
    image.name = path[..path.len().saturating_sub(1)].to_vec();
    crate::diagnostic::report_ms(
        b"[dynlinker] stream load ms=",
        crate::diagnostic::now_ms().saturating_sub(load_ts),
    );
    Ok(image)
}

fn load_image(
    path: &[u8],
    expected_digest: Option<[u8; 32]>,
    packed: Option<&PackedImage>,
    allow_shared: bool,
) -> LinkResult<Box<Image>> {
    let load_ts = crate::diagnostic::now_ms();
    if expected_digest.is_none() {
        crate::diagnostic::report_marker(b"[dynlinker] load path=stream\n");
        return load_image_streaming(
            path,
            packed.map(|p| PackedStreamSource { offset: p.offset, length: p.length }),
            allow_shared,
        );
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
            read_diag(read, offset as u64, size - offset);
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
        // 源是堆 Vec、目标是新分配的匿名 mmap,区间不重叠;逐字节
        // volatile 在 TCG 下每字节都是完整内存往返,大段(libsystem
        // 262KB)装载纯浪费——bulk 拷贝语义等价。
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr().add(source), destination as *mut u8, file_size);
        }
        if ph.memsz > ph.filesz {
            let mut zero = destination
                .checked_add(ph.filesz)
                .ok_or_else(|| load_fail(b"address-layout"))?;
            let mut remaining = usize::try_from(ph.memsz - ph.filesz)
                .map_err(|_| load_fail(b"load-segment"))?;
            while remaining != 0 {
                let count = remaining.min(4096);
                // 同上:目标是新 mmap,无别名——块填 0 语义等价。
                unsafe {
                    ptr::write_bytes(zero as *mut u8, 0, count);
                }
                zero += count as u64;
                remaining -= count;
            }
        }
    }
    load_trace(b"segments copied");

    let (shared_pages, packed_pages) = if allow_shared {
        install_shared_system_pages(path, base, &phdrs, packed.map(|p| (p.offset, p.length)))
    } else {
        (0, 0)
    };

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
    crate::diagnostic::report_ms(
        b"[dynlinker] verified load ms=",
        crate::diagnostic::now_ms().saturating_sub(load_ts),
    );
    Ok(image)
}

// 只读段跨进程共享页安装(批量 rtld_map_*_pages):已证实可安全开启。
// 此前疑似的"安装覆盖用户页"实为 fd 漏翻译(lseek 跨进程挪偏移)与
// io_base 遮蔽两个 bug 的混杂表现;fd 翻译修复后 28 连净启动、PMM
// 探测器(dec-下溢/带引用释放/安装后归零审计)零命中。
const ENABLE_SHARED_PAGE_INSTALL: bool = true;

pub(crate) fn load(path: &[u8]) -> LinkResult<Box<Image>> {
    load_image(path, None, None, ENABLE_SHARED_PAGE_INSTALL)
        .map_err(|error| LinkError::with_detail(b"unable to load image: ", error.as_bytes()))
}

pub(crate) fn load_verified(path: &[u8], expected_digest: [u8; 32]) -> LinkResult<Box<Image>> {
    load_image(path, Some(expected_digest), None, ENABLE_SHARED_PAGE_INSTALL)
}

/// 闭包签名已由调用方校验:逐库流式加载(无整文件读+哈希)。优先从
/// 打包共享镜像单文件按偏移流式读(整个闭包装载全程只 open 一个数据
/// 文件);未命中打包条目或打包读失败时回退逐库 open,装载语义不变。
pub(crate) fn load_streaming(path: &[u8]) -> LinkResult<Box<Image>> {
    if let Some(src) = crate::socache::packed_stream_source(path) {
        match load_image_streaming(path, Some(src), ENABLE_SHARED_PAGE_INSTALL) {
            Ok(image) => return Ok(image),
            Err(_) => crate::diagnostic::report(b"[dynlinker] packed-stream failed, fallback\n"),
        }
    }
    load_image_streaming(path, None, ENABLE_SHARED_PAGE_INSTALL)
}

pub(crate) fn load_verified_untrusted(path: &[u8], expected_digest: [u8; 32]) -> LinkResult<Box<Image>> {
    load_image(path, Some(expected_digest), None, ENABLE_SHARED_PAGE_INSTALL)
}

pub(crate) fn load_packed(
    path: &[u8],
    expected_digest: [u8; 32],
    packed: &PackedImage,
) -> LinkResult<Box<Image>> {
    load_image(path, Some(expected_digest), Some(packed), ENABLE_SHARED_PAGE_INSTALL)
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
