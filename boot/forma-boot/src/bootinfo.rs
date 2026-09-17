//! Loader-neutral kernel handoff ABI.
//!
//! Firmware UI, boot targets, framebuffer presentation, and configuration
//! remain loader-owned. The kernel only receives memory, reservations, and
//! optional entropy through this versioned C ABI.

pub const BOOT_INFO_VERSION: u32 = 3;
pub const MEMORY_USABLE: u32 = 1;
pub const BOOT_INFO_FRAMEBUFFER_VALID: u64 = 1 << 1;
pub const BOOT_INFO_ACPI_VALID: u64 = 1 << 2;
pub const PIXEL_FORMAT_RGB: u32 = 0;
pub const PIXEL_FORMAT_BGR: u32 = 1;

/// Loader-private menu choice. It is intentionally not part of `BootInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootTarget {
    Gui,
    Tty,
    Vga,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootMemoryRegion {
    pub base: u64,
    pub length: u64,
    pub kind: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct BootInfo {
    pub version: u32,
    pub size: u32,
    pub memory_map: *const BootMemoryRegion,
    pub memory_map_len: usize,
    pub kernel_phys_start: u64,
    pub kernel_phys_end: u64,
    pub loader_flags: u64,
    pub entropy_seed: [u8; 32],
    pub framebuffer_base: u64,
    pub framebuffer_size: u64,
    pub framebuffer_width: u32,
    pub framebuffer_height: u32,
    pub framebuffer_stride: u32,
    pub framebuffer_format: u32,
    pub acpi_rsdp: u64,
}

impl BootInfo {
    pub const fn new(
        memory_map: *const BootMemoryRegion,
        memory_map_len: usize,
        kernel_phys_start: u64,
        kernel_phys_end: u64,
    ) -> Self {
        Self {
            version: BOOT_INFO_VERSION,
            size: core::mem::size_of::<Self>() as u32,
            memory_map,
            memory_map_len,
            kernel_phys_start,
            kernel_phys_end,
            loader_flags: 0,
            entropy_seed: [0; 32],
            framebuffer_base: 0,
            framebuffer_size: 0,
            framebuffer_width: 0,
            framebuffer_height: 0,
            framebuffer_stride: 0,
            framebuffer_format: 0,
            acpi_rsdp: 0,
        }
    }
}
