//! Loader-neutral kernel handoff ABI.
//!
//! Firmware UI, boot targets, framebuffer presentation, and configuration
//! remain loader-owned. The kernel only receives memory, reservations, and
//! optional entropy through this versioned C ABI.
//!
//! v4：新增 `KmodRegion` 数组——forma-boot 从 ESP 读入引导关键 .kmod
//! （ahci/virtio_blk），内核挂盘 worker 在任何块设备访问之前装载。
//! 与 kernel/src/boot/boot_info.rs 逐字段同构（`BootTarget` 例外：loader
//! 私有，不属于交接结构）。

pub const BOOT_INFO_VERSION: u32 = 4;
pub const MEMORY_USABLE: u32 = 1;
pub const BOOT_INFO_ENTROPY_VALID: u64 = 1 << 0;
pub const BOOT_INFO_FRAMEBUFFER_VALID: u64 = 1 << 1;
pub const BOOT_INFO_ACPI_VALID: u64 = 1 << 2;
pub const BOOT_INFO_KMODS_VALID: u64 = 1 << 3;
pub const PIXEL_FORMAT_RGB: u32 = 0;
pub const PIXEL_FORMAT_BGR: u32 = 1;

/// Loader-private menu choice (F12 菜单:GUI/TTY/VGA)。枚举本身不进
/// `BootInfo`（避免两边枚举型漂移），选定值编码进 `loader_flags` bit4..5。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootTarget {
    Gui,
    Tty,
    Vga,
}

pub const BOOT_TARGET_SHIFT: u64 = 4;

impl BootTarget {
    pub const fn bits(self) -> u64 {
        match self {
            BootTarget::Gui => 0,
            BootTarget::Tty => 1,
            BootTarget::Vga => 2,
        }
    }
}

/// v4：forma-boot 交接的引导关键 .kmod（ahci/virtio_blk）。
/// `phys` 是 loader AllocatePages 的物理基址，`len` 为文件字节数。
/// 页为 LOADER_DATA：内存图中标为非可用，装载后不回收（KB 级）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KmodRegion {
    pub slot: u32,
    pub reserved: u32,
    pub phys: u64,
    pub len: u64,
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
    /// v4：引导 kmod 区数组（BOOT_INFO_KMODS_VALID 置位时有效）。
    pub kmods: *const KmodRegion,
    pub kmods_len: usize,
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
            kmods: core::ptr::null(),
            kmods_len: 0,
        }
    }
}
