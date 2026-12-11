//! FormaOS UEFI Bootloader
//!
//! 纯 Rust 编写的 UEFI 引导程序。
//! 流程：F12 检测 → [F12菜单] → 加载 PIE 内核 → [跳转]
//! 不按 F12：静默启动，无画面输出。出现错误时才显示错误画面。

#![no_std]
#![no_main]
#![allow(dead_code)]

mod bootinfo;
mod display;
mod font_cn;
mod generated_icons;
mod lang;
mod loader;
mod menu;
mod recovery;
mod ui;

extern crate alloc;

use crate::lang::Lang;
use core::panic::PanicInfo;
use embedded_graphics::mono_font::ascii::FONT_10X20;
use uefi::boot::{AllocateType, MemoryType};
use uefi::entry;
use uefi::mem::memory_map::MemoryMap;
use uefi::prelude::*;

const ACPI_10_TABLE_GUID: uefi::Guid = uefi::Guid::new(
    0xeb9d2d30u32.to_le_bytes(),
    0x2d88u16.to_le_bytes(),
    0x11d3u16.to_le_bytes(),
    0x9a,
    0x16,
    [0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);
const ACPI_20_TABLE_GUID: uefi::Guid = uefi::Guid::new(
    0x8868e871u32.to_le_bytes(),
    0xe4f1u16.to_le_bytes(),
    0x11d3u16.to_le_bytes(),
    0xbc,
    0x22,
    [0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81],
);

#[entry]
fn efi_main() -> Status {
    uefi::helpers::init().expect("Failed to init UEFI helpers");

    let mut config = lang::read_config();
    let lang = config.lang;
    let mut resolution = config.resolution;
    let mut kernel_path_buf = [0u8; 128];
    let mut cmdline_buf = [0u8; 256];
    kernel_path_buf[..config.kernel_path_len]
        .copy_from_slice(&config.kernel_path[..config.kernel_path_len]);
    cmdline_buf[..config.cmdline_len].copy_from_slice(&config.cmdline[..config.cmdline_len]);

    // 1. F12 / F8 检测（无显示输出，2s 超时）
    let (f12_pressed, f8_pressed) = menu::check_boot_keys(config.menu_timeout_ms);

    // F8: loader-resident recovery console (no kernel/rootfs dependency).
    if f8_pressed {
        let mut display = display::Display::new();
        display.init(resolution);
        match recovery::run(&mut display, &lang) {
            recovery::RecoveryAction::Boot => {
                let target = config.default_target;
                boot_kernel(
                    &target,
                    true,
                    &lang,
                    resolution,
                    &kernel_path_buf[..config.kernel_path_len],
                    &cmdline_buf[..config.cmdline_len],
                );
            }
            recovery::RecoveryAction::Menu => {
                let selected = menu::show_menu(&mut display, &lang, config.mouse_divisor, &mut config);
                resolution = config.resolution;
                boot_kernel(
                    &selected,
                    true,
                    &lang,
                    resolution,
                    &kernel_path_buf[..config.kernel_path_len],
                    &cmdline_buf[..config.cmdline_len],
                );
            }
            recovery::RecoveryAction::Reset => recovery::reset_reboot(),
        }
    }

    // 2. 启动目标
    let target = if f12_pressed {
        let mut display = display::Display::new();
        display.init(resolution);
        let selected = menu::show_menu(&mut display, &lang, config.mouse_divisor, &mut config);
        resolution = config.resolution;
        selected
    } else {
        config.default_target
    };

    // 3. 加载内核（显示可选：F12 路径已有 display，否则延迟初始化）
    boot_kernel(
        &target,
        f12_pressed,
        &lang,
        resolution,
        &kernel_path_buf[..config.kernel_path_len],
        &cmdline_buf[..config.cmdline_len],
    );
}

/// 加载内核并跳转到入口。
fn boot_kernel(
    target: &bootinfo::BootTarget,
    display_available: bool,
    lang: &Lang,
    resolution: (usize, usize),
    kernel_path: &[u8],
    _cmdline: &[u8],
) -> ! {
    let mut display: Option<display::Display> = if display_available {
        let mut d = display::Display::new();
        d.init(resolution);
        Some(d)
    } else {
        None
    };

    // Acquire GOP before loading the kernel. This matches the F12 menu path
    // and avoids an OVMF/GTK firmware timing issue where opening GOP after a
    // large EFI file load can block before ExitBootServices. Initializing the
    // display alone does not draw anything on the normal quiet-boot path.
    ensure_display(&mut display, resolution);

    let mut kernel: Option<loader::LoadedKernel> = None;
    for _attempt in 0..3 {
        match loader::load_kernel(kernel_path) {
            Ok(k) => {
                kernel = Some(k);
                break;
            }
            Err(e) => {
                if let Some(d) = display.as_mut() {
                    show_graphics_error(d, "KERNEL_LOAD_FAILED", e, true);
                } else {
                    show_console_error("KERNEL_LOAD_FAILED", e, true);
                }
                log::error!("Kernel load failed (attempt {}): {}", _attempt + 1, e);

                if !wait_for_retry() {
                    log::info!("Retry cancelled or timed out; shutting down");
                    uefi::runtime::reset(uefi::runtime::ResetType::SHUTDOWN, Status::SUCCESS, None);
                }
            }
        }
    }

    let kernel = match kernel {
        Some(k) => k,
        None => {
            // 内核连续加载失败：进入 loader 内嵌恢复控制台，不再直接关机。
            ensure_display(&mut display, resolution);
            if let Some(d) = display.as_mut() {
                match recovery::run(d, lang) {
                    recovery::RecoveryAction::Boot => {
                        boot_kernel(target, true, lang, resolution, kernel_path, _cmdline)
                    }
                    recovery::RecoveryAction::Menu => {
                        // 菜单需要可变配置；恢复控制台里选择 menu 时重启，
                        // 用户可在下一次启动按 F12。
                        recovery::reset_reboot()
                    }
                    recovery::RecoveryAction::Reset => recovery::reset_reboot(),
                }
            } else {
                uefi::runtime::reset(uefi::runtime::ResetType::SHUTDOWN, Status::SUCCESS, None);
            }
        }
    };
    log::info!(
        "Kernel loaded: entry={:#x}, physical={:#x}..{:#x}",
        kernel.entry,
        kernel.phys_start,
        kernel.phys_end
    );

    // 引导关键 .kmod（BootInfo v4 交接）。模块清单来自 ESP 的
    // kmods.manifest（build.js 由 image_config.json 生成）；loader 不再
    // 硬编码模块名，避免与内核/镜像配置漂移。
    let mut kmod_regions = [bootinfo::KmodRegion {
        slot: 0,
        reserved: 0,
        phys: 0,
        len: 0,
    }; 6];
    let mut kmod_count = 0usize;
    match loader::read_esp_file(b"kmods.manifest") {
        Ok(raw) => {
            let text = core::str::from_utf8(&raw).unwrap_or("");
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut fields = line.split_whitespace();
                let Some(name) = fields.next() else { continue };
                let Some(slot) = fields.next().and_then(|v| v.parse::<u32>().ok()) else { continue };
                let Some(boot) = fields.next() else { continue };
                if boot != "1" || slot >= 6 || kmod_count >= kmod_regions.len() {
                    continue;
                }
                let file = alloc::format!("{name}.kmod");
                match loader::load_kmod(file.as_bytes()) {
                    Ok((phys, len)) => {
                        log::info!("kmod {} at {:#x} ({} bytes)", file, phys, len);
                        kmod_regions[kmod_count] = bootinfo::KmodRegion {
                            slot,
                            reserved: 0,
                            phys,
                            len,
                        };
                        kmod_count += 1;
                    }
                    Err(e) => {
                        log::warn!("kmod {} missing: {}", file, e);
                        // 保留槽位占位（phys/len=0），内核据此记录 failed，
                        // devmgr 才能看到缺失的引导模块。
                        kmod_regions[kmod_count] = bootinfo::KmodRegion {
                            slot,
                            reserved: 0,
                            phys: 0,
                            len: 0,
                        };
                        kmod_count += 1;
                    }
                }
            }
        }
        Err(e) => {
            log::warn!("kmods.manifest missing: {}", e);
        }
    }

    // 显示启动状态（仅 F12 路径）
    if display_available {
        ensure_display(&mut display, resolution);
        let d = display.as_mut().unwrap();
        d.draw_gradient_bg();

        let status_y = (d.fb_height / 2 + 40) as usize;
        d.draw_text_cn(
            60,
            status_y,
            lang::get("booting", *lang),
            &[0xAA, 0xAA, 0xAA, 0xFF],
            &font_cn::CN_FONT,
        );
        d.flush();

        let msg = format_entry(kernel.entry);
        d.draw_text_cn(
            60,
            status_y,
            lang::get("kernel_ok", *lang),
            &[0x00, 0xFF, 0x00, 0xFF],
            &font_cn::CN_FONT,
        );
        d.draw_text(60, status_y + 20, &msg, &[0xAA, 0xAA, 0xAA, 0xFF]);
        d.draw_text_cn(
            60,
            status_y + 40,
            lang::get("target_label", *lang),
            &[0xAA, 0xAA, 0xAA, 0xFF],
            &font_cn::CN_FONT,
        );
        let tx = 60 + (FONT_10X20.character_size.width * 8) as usize;
        d.draw_text_cn(
            tx,
            status_y + 40,
            target_str(target, lang),
            &[0xFF, 0xFF, 0x00, 0xFF],
            &font_cn::CN_FONT,
        );
        d.flush();
    }

    // GOP was initialized before loading the kernel. Do not reacquire it here:
    // that late firmware operation is unreliable on some OVMF/GTK paths.

    let entry_size = core::mem::size_of::<bootinfo::BootMemoryRegion>();
    // Size the conversion buffer from a fresh map, then reserve extra entries
    // for the two allocations below and firmware bookkeeping changes.
    let estimated_entries = uefi::boot::memory_map(MemoryType::LOADER_DATA)
        .map(|map| map.entries().count())
        .unwrap_or(256)
        .saturating_add(32);
    let map_bytes = estimated_entries.saturating_mul(entry_size);
    let map_pages = map_bytes.div_ceil(4096).max(1);
    // BootInfo must remain reachable after the kernel replaces firmware page
    // tables with its bootstrap identity map.
    const BOOTSTRAP_IDENTITY_LIMIT: u64 = 0x4000_0000;
    let map_alloc = uefi::boot::allocate_pages(
        AllocateType::MaxAddress(BOOTSTRAP_IDENTITY_LIMIT - 1),
        MemoryType::LOADER_DATA,
        map_pages,
    );
    let boot_info_alloc = uefi::boot::allocate_pages(
        AllocateType::MaxAddress(BOOTSTRAP_IDENTITY_LIMIT - 1),
        MemoryType::LOADER_DATA,
        1,
    );
    // v4：KmodRegion 数组页（与 BootInfo 同策略：恒等映射窗内、
    // LOADER_DATA、ExitBootServices 后存活）。
    let kmod_info_alloc = uefi::boot::allocate_pages(
        AllocateType::MaxAddress(BOOTSTRAP_IDENTITY_LIMIT - 1),
        MemoryType::LOADER_DATA,
        1,
    );

    let (mem_map_ptr, boot_info_ptr, kmod_info_ptr) =
        match (map_alloc, boot_info_alloc, kmod_info_alloc) {
            (Ok(m), Ok(b), Ok(k)) => {
                (m.as_ptr() as u64, b.as_ptr() as u64, k.as_ptr() as u64)
            }
            _ => {
                log::error!("Failed to allocate pages");
                show_console_error("MEM_ALLOC_FAILED", lang::get("mem_fail", *lang), false);
                uefi::runtime::reset(uefi::runtime::ResetType::SHUTDOWN, Status::SUCCESS, None);
            }
        };

    // Capture this while the UEFI system table is still usable. The RSDP
    // itself remains valid after ExitBootServices.
    let acpi_rsdp = uefi::system::with_config_table(|tables| {
        tables
            .iter()
            .find(|entry| entry.guid == ACPI_20_TABLE_GUID)
            .or_else(|| {
                tables
                    .iter()
                    .find(|entry| entry.guid == ACPI_10_TABLE_GUID)
            })
            .map(|entry| entry.address as u64)
            .unwrap_or(0)
    });

    log::info!("Exiting boot services with {} map pages", map_pages);
    let mem_map = unsafe { uefi::boot::exit_boot_services(None) };
    let map_capacity = map_pages * 4096;

    let mut off = 0usize;
    for entry in mem_map.entries() {
        if off + entry_size > map_capacity {
            // Boot services are gone, so drawing/logging is unavailable. Never
            // corrupt BootInfo or adjacent loader memory on an oversized map.
            loop {
                core::hint::spin_loop();
            }
        }
        let e = bootinfo::BootMemoryRegion {
            base: entry.phys_start,
            length: entry.page_count * 4096,
            kind: if entry.ty == MemoryType::CONVENTIONAL {
                bootinfo::MEMORY_USABLE
            } else {
                0
            },
            reserved: 0,
        };
        unsafe {
            core::ptr::write(
                (mem_map_ptr + off as u64) as *mut bootinfo::BootMemoryRegion,
                e,
            );
        }
        off += entry_size;
    }

    let display = display.as_ref().expect("GOP initialized before handoff");
    let mut boot_info = bootinfo::BootInfo::new(
        mem_map_ptr as *const bootinfo::BootMemoryRegion,
        off / entry_size,
        kernel.phys_start,
        kernel.phys_end,
    );
    if display.fb_base != 0
        && display.fb_size != 0
        && display.fb_width != 0
        && display.fb_height != 0
        && matches!(
            display.fb_format,
            bootinfo::PIXEL_FORMAT_RGB | bootinfo::PIXEL_FORMAT_BGR
        )
    {
        boot_info.loader_flags |= bootinfo::BOOT_INFO_FRAMEBUFFER_VALID;
        boot_info.framebuffer_base = display.fb_base;
        boot_info.framebuffer_size = display.fb_size as u64;
        boot_info.framebuffer_width = display.fb_width;
        boot_info.framebuffer_height = display.fb_height;
        boot_info.framebuffer_stride = display.fb_stride;
        boot_info.framebuffer_format = display.fb_format;
    }

    if acpi_rsdp != 0 {
        boot_info.loader_flags |= bootinfo::BOOT_INFO_ACPI_VALID;
        boot_info.acpi_rsdp = acpi_rsdp;
    }

    // 启动目标交给内核(GUI/TTY/VGA):显示归属与文本渲染器是否接管
    // 取决于它,不能只留在 loader 的菜单状态里。
    boot_info.loader_flags |= target.bits() << bootinfo::BOOT_TARGET_SHIFT;

    // v4：引导 kmod 区数组落页 + 置位。数组页与 BootInfo 同在恒等
    // 映射窗内，内核 load_boot_modules 经该裸指针读取。
    if kmod_count > 0 {
        for i in 0..kmod_count {
            unsafe {
                core::ptr::write(
                    (kmod_info_ptr as *mut bootinfo::KmodRegion).add(i),
                    kmod_regions[i],
                );
            }
        }
        boot_info.loader_flags |= bootinfo::BOOT_INFO_KMODS_VALID;
        boot_info.kmods = kmod_info_ptr as *const bootinfo::KmodRegion;
        boot_info.kmods_len = kmod_count;
    }

    unsafe {
        core::ptr::write(boot_info_ptr as *mut bootinfo::BootInfo, boot_info);
    }

    let entry_fn: extern "sysv64" fn(*const bootinfo::BootInfo) -> ! =
        unsafe { core::mem::transmute(kernel.entry) };
    entry_fn(boot_info_ptr as *const bootinfo::BootInfo);
}

/// 确保 display 已初始化；若尚未初始化则初始化。
fn ensure_display(display: &mut Option<display::Display>, resolution: (usize, usize)) {
    if display.is_none() {
        let mut d = display::Display::new();
        d.init(resolution);
        *display = Some(d);
    }
}

/// 等待用户按键：R=重试，Esc=退出
fn wait_for_retry() -> bool {
    use core::cell::Cell;
    use uefi::proto::console::text::{Key, ScanCode};
    use uefi::Char16;

    for _ in 0..300 {
        let key = Cell::new(None::<Key>);
        uefi::system::with_stdin(|stdin| {
            if let Ok(Some(k)) = stdin.read_key() {
                key.set(Some(k));
            }
        });
        match key.get() {
            Some(Key::Printable(c))
                if c == Char16::try_from(b'r' as u16).unwrap()
                    || c == Char16::try_from(b'R' as u16).unwrap() =>
            {
                return true
            }
            Some(Key::Special(ScanCode::ESCAPE)) => {
                uefi::runtime::reset(uefi::runtime::ResetType::SHUTDOWN, Status::SUCCESS, None)
            }
            _ => {}
        }
        uefi::boot::stall(50_000);
    }
    false
}

fn format_entry(entry: u64) -> alloc::vec::Vec<u8> {
    alloc::format!("Entry: {:#x}", entry).into_bytes()
}

fn show_console_error(code: &str, message: &str, retryable: bool) {
    use core::fmt::Write;
    use uefi::proto::console::text::Color;

    uefi::system::with_stdout(|stdout| {
        // Reinitialize the firmware text console after a GOP mode has been
        // selected; several firmware implementations otherwise leave it blank.
        let _ = stdout.reset(false);
        let _ = stdout.set_color(Color::White, Color::Black);
        let _ = stdout.clear();
        let _ = writeln!(stdout, "{}", code);
        let _ = writeln!(stdout, "{}", message);
        if retryable {
            let _ = write!(stdout, "R Retry   Esc Power off");
        }
    });

    // Do not reinitialize GOP here. Re-selecting a fallback mode (historically
    // 640x480) corrupts the active framebuffer and presents as a duplicated
    // split-screen after a failed kernel load. The text/serial console above
    // is the canonical error page; keep the current graphics mode untouched.
}

fn show_graphics_error(display: &mut display::Display, code: &str, message: &str, retryable: bool) {
    display.fill_rect(
        0,
        0,
        display.fb_width as usize,
        display.fb_height as usize,
        &[0, 0, 0, 0xFF],
    );
    display.draw_text(24, 48, code.as_bytes(), &[0xFF, 0xFF, 0xFF, 0xFF]);
    display.draw_text(24, 80, message.as_bytes(), &[0xFF, 0xFF, 0xFF, 0xFF]);
    if retryable {
        display.draw_text(
            24,
            display.fb_height.saturating_sub(32) as usize,
            b"R Retry   Esc Power off",
            &[0xFF, 0xFF, 0xFF, 0xFF],
        );
    }
    display.flush();
}

fn target_str(target: &bootinfo::BootTarget, lang: &Lang) -> &'static str {
    match (target, lang) {
        (bootinfo::BootTarget::Gui, Lang::Zh) => "桌面",
        (bootinfo::BootTarget::Tty, Lang::Zh) => "终端",
        (bootinfo::BootTarget::Vga, Lang::Zh) => "恢复",
        (bootinfo::BootTarget::Gui, Lang::En) => "Desktop",
        (bootinfo::BootTarget::Tty, Lang::En) => "Terminal",
        (bootinfo::BootTarget::Vga, Lang::En) => "Recovery",
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    if let Some(msg) = info.message().as_str() {
        uefi::println!("[PANIC] {}", msg);
    }
    loop {
        core::hint::spin_loop();
    }
}
