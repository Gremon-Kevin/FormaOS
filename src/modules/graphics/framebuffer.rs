//! Framebuffer driver using Bochs VBE (BGA-compatible).
//!
//! Bochs VBE is a simple VBE-emulation interface found in QEMU (stdvga).
//! Registers are accessed via I/O ports 0x1CE (index) / 0x1CF (data).
//! The linear framebuffer lives at physical address 0xE0000000.
//!
//! Resolution: 1024×768×32bpp  (3 MiB framebuffer)

use crate::io::{inw, outw};
use crate::pmm;
use crate::vmm;
use crate::vmm::UserPageDir;

/// VBE_DISPI index register
const VBE_DISPI_INDEX: u16 = 0x1CE;
/// VBE_DISPI data register
const VBE_DISPI_DATA: u16 = 0x1CF;

// VBE_DISPI index values
const VBE_DISPI_INDEX_XRES: u16 = 1;
const VBE_DISPI_INDEX_YRES: u16 = 2;
const VBE_DISPI_INDEX_BPP: u16 = 3;
const VBE_DISPI_INDEX_ENABLE: u16 = 4;
const VBE_DISPI_INDEX_BANK: u16 = 5;
const VBE_DISPI_INDEX_VIRT_WIDTH: u16 = 6;

// VBE_DISPI_ENABLE flags
const VBE_DISPI_DISABLED: u16 = 0x00;
const VBE_DISPI_ENABLED: u16 = 0x01;
const VBE_DISPI_LFB_ENABLED: u16 = 0x40;
const VBE_DISPI_NOCLEARMEM: u16 = 0x80;

const VBE_DISPI_ID4: u16 = 0xB0C4;

/// Physical address of the linear framebuffer (Bochs VBE hard-wired).
pub const FB_PHYS_BASE: u64 = 0xE000_0000;

/// Display mode configuration
pub const WIDTH: u32 = 1024;
pub const HEIGHT: u32 = 768;
pub const BPP: u8 = 32;

/// Bytes per pixel
pub const BYTES_PER_PIXEL: u32 = 4;

/// Stride (bytes per scan line)
pub const PITCH: u32 = WIDTH * BYTES_PER_PIXEL;

/// Total framebuffer size in bytes
pub const FB_SIZE: u32 = PITCH * HEIGHT;

/// Framebuffer size in pages
pub const FB_PAGES: u32 = (FB_SIZE + 4095) / 4096;

/// Framebuffer information exposed to userspace.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct FbInfo {
    pub width: u32,
    pub height: u32,
    pub bpp: u8,
    pub pitch: u32,
    pub fb_size: u32,
}

/// Global framebuffer info set once during init.
static mut FB_INFO: Option<FbInfo> = None;

/// Write to a VBE_DISPI index/data register pair.
fn vbe_write(index: u16, value: u16) {
    outw(VBE_DISPI_INDEX, index);
    outw(VBE_DISPI_DATA, value);
}

/// Read from a VBE_DISPI index/data register pair.
fn vbe_read(index: u16) -> u16 {
    outw(VBE_DISPI_INDEX, index);
    inw(VBE_DISPI_DATA)
}

/// Initialise the Bochs VBE framebuffer.
///
/// Must be called after VMM initialisation so the physical map window is
/// available.  Sets 1024×768×32bpp mode with LFB enabled.
pub fn init() -> Result<(), &'static str> {
    // Check for Bochs VBE presence by reading the ID register (index 0).
    outw(VBE_DISPI_INDEX, 0);
    let id = inw(VBE_DISPI_DATA);
    if id != VBE_DISPI_ID4 {
        return Err("Bochs VBE not detected");
    }

    // Disable while configuring
    vbe_write(VBE_DISPI_INDEX_ENABLE, VBE_DISPI_DISABLED);

    // Set resolution and bpp
    vbe_write(VBE_DISPI_INDEX_XRES, WIDTH as u16);
    vbe_write(VBE_DISPI_INDEX_YRES, HEIGHT as u16);
    vbe_write(VBE_DISPI_INDEX_BPP, BPP as u16);
    vbe_write(VBE_DISPI_INDEX_VIRT_WIDTH, WIDTH as u16);

    // Enable with LFB
    vbe_write(
        VBE_DISPI_INDEX_ENABLE,
        VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED | VBE_DISPI_NOCLEARMEM,
    );

    // Enable bank 0
    vbe_write(VBE_DISPI_INDEX_BANK, 0);

    // Verify the mode was accepted
    let xres = vbe_read(VBE_DISPI_INDEX_XRES);
    let yres = vbe_read(VBE_DISPI_INDEX_YRES);
    let bpp = vbe_read(VBE_DISPI_INDEX_BPP);
    if xres != WIDTH as u16 || yres != HEIGHT as u16 || bpp != BPP as u16 {
        return Err("Bochs VBE mode set failed");
    }

    // Fill framebuffer with black (0) via the physical map window
    unsafe {
        let fb = vmm::phys_win(FB_PHYS_BASE as u32);
        for i in 0..FB_SIZE as usize {
            *fb.add(i) = 0;
        }
    }

    unsafe {
        FB_INFO = Some(FbInfo {
            width: WIDTH,
            height: HEIGHT,
            bpp: BPP,
            pitch: PITCH,
            fb_size: FB_SIZE,
        });
    }

    crate::vga::println!(
        "[FB] Bochs VBE: {}x{}x{} LFB @ 0x{:X}",
        WIDTH,
        HEIGHT,
        BPP,
        FB_PHYS_BASE
    );
    Ok(())
}

/// Return the framebuffer info if initialised.
pub fn get_info() -> Option<FbInfo> {
    unsafe { FB_INFO }
}

/// Map the framebuffer physical pages into the given user page directory.
///
/// Returns the virtual address where the framebuffer is mapped (or an error).
/// The framebuffer receives a free randomized user virtual range. Its address
/// is process-local and must not be treated as an ABI constant.
pub fn map_for_pd(pd: &UserPageDir) -> Result<u64, i32> {
    let info = get_info().ok_or(-22)?; // EINVAL
    let fb_pages = (info.fb_size as usize + 4095) / 4096;
    let fb_virt =
        vmm::find_random_free_user_range(pd, vmm::USER_BASE, fb_pages, vmm::USER_MMAP_MAX)
            .ok_or(-12)?;

    // Map with PCD | PWT to prevent caching of MMIO memory
    let ok = vmm::with_user_page_tables(|| {
        vmm::map_phys_pages(
            pd,
            fb_virt,
            FB_PHYS_BASE,
            fb_pages,
            vmm::PTE_PCD | vmm::PTE_PWT,
        )
    });
    if !ok {
        return Err(-12);
    } // ENOMEM
    Ok(fb_virt)
}
