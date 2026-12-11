//! Loader-neutral handoff contract for BIOS and future UEFI bootloaders.
//!
//! All addresses are physical except `memory_map`, which is a pointer valid in
//! the page tables installed by the loader when it transfers control.

pub const BOOT_INFO_VERSION: u32 = 4;
pub const MEMORY_USABLE: u32 = 1;
pub const BOOT_INFO_ENTROPY_VALID: u64 = 1 << 0;
pub const BOOT_INFO_FRAMEBUFFER_VALID: u64 = 1 << 1;
pub const BOOT_INFO_ACPI_VALID: u64 = 1 << 2;
pub const BOOT_INFO_KMODS_VALID: u64 = 1 << 3;
pub const PIXEL_FORMAT_RGB: u32 = 0;
pub const PIXEL_FORMAT_BGR: u32 = 1;
const MAX_MEMORY_MAP_ENTRIES: usize = 1 << 20;

/// v4：forma-boot 交接的引导关键 .kmod（ahci/virtio_blk）。
/// `phys` 是 loader AllocatePages 的物理基址，`len` 为文件字节数。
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

impl BootMemoryRegion {
    /// Optional NUMA proximity-domain id supplied by a NUMA-aware loader.
    /// Existing loaders leave these reserved high bits zero, selecting node 0.
    pub const fn numa_node(&self) -> u8 { (self.reserved >> 24) as u8 }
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
    /// Physical address of the firmware-provided RSDP, when available.
    pub acpi_rsdp: u64,
    /// v4：引导 kmod 区数组（BOOT_INFO_KMODS_VALID 置位时有效）。
    pub kmods: *const KmodRegion,
    pub kmods_len: usize,
}

/// loader 把 F12 菜单选定的启动目标编码进 `loader_flags` 的 bit4..5
/// （loader 私有 `BootTarget` 不进结构体，避免两边枚举型漂移）。
pub const BOOT_TARGET_SHIFT: u64 = 4;
pub const BOOT_TARGET_MASK: u64 = 0b11 << BOOT_TARGET_SHIFT;

impl BootInfo {
    pub const fn new(
        memory_map: *const BootMemoryRegion,
        memory_map_len: usize,
        kernel_phys_start: u64,
        kernel_phys_end: u64,
        loader_flags: u64,
    ) -> Self {
        Self {
            version: BOOT_INFO_VERSION,
            size: core::mem::size_of::<Self>() as u32,
            memory_map,
            memory_map_len,
            kernel_phys_start,
            kernel_phys_end,
            loader_flags,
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

    /// 引导目标(0=GUI、1=TTY framebuffer console、2=VGA 恢复)。
    pub fn boot_target(&self) -> u32 {
        ((self.loader_flags & BOOT_TARGET_MASK) >> BOOT_TARGET_SHIFT) as u32
    }

    pub unsafe fn memory_regions(&self) -> &[BootMemoryRegion] {        if self.memory_map.is_null() {
            &[]
        } else {
            core::slice::from_raw_parts(self.memory_map, self.memory_map_len)
        }
    }

    pub fn is_valid(&self) -> bool {
        self.version == BOOT_INFO_VERSION
            && self.size as usize >= core::mem::size_of::<Self>()
            && !self.memory_map.is_null()
            && (1..=MAX_MEMORY_MAP_ENTRIES).contains(&self.memory_map_len)
            && (self.memory_map as usize) % core::mem::align_of::<BootMemoryRegion>() == 0
            && self.kernel_phys_start < self.kernel_phys_end
            && self.kernel_phys_end <= 0x4000_0000
    }
}

// -----------------------------------------------------------------------
// 内核镜像装载区间（诊断用）
//
// 崩溃现场打印的 RIP 是**物理/恒等地址**，随每次引导的装载基址漂移
// （`MaxAddress` 分配），单看十六进制无法定位到符号。这里在 boot 时记下
// 装载区间，crash dump 再把它换算成「镜像内偏移」，可直接对 `llvm-nm`
// 查符号。
// -----------------------------------------------------------------------
static IMAGE_START: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static IMAGE_END: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn set_kernel_image(start: u64, end: u64) {
    IMAGE_START.store(start, core::sync::atomic::Ordering::Relaxed);
    IMAGE_END.store(end, core::sync::atomic::Ordering::Relaxed);
}

/// (start, end)；未初始化时为 (0, 0)。
pub fn kernel_image() -> (u64, u64) {
    (
        IMAGE_START.load(core::sync::atomic::Ordering::Relaxed),
        IMAGE_END.load(core::sync::atomic::Ordering::Relaxed),
    )
}

/// 把地址换算成内核镜像内偏移；不在镜像内返回 None。
pub fn kernel_image_offset(addr: u64) -> Option<u64> {
    let (start, end) = kernel_image();
    if start != 0 && addr >= start && addr < end {
        Some(addr - start)
    } else {
        None
    }
}
