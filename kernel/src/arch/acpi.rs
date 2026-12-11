// src/acpi.rs：保护模式内核的 ACPI 电源管理。
//
// Implements:
//   1. RSDP (Root System Description Pointer) discovery
//   2. RSDT parsing to locate FADT
//   3. FADT parsing to get PM1a_CNT_BLK and SLP_TYP values
//   4. Software power-off (S5 shutdown) via ACPI SCI
//   5. System reset via ACPI Reset Register (FADT v2+)
//
// Reference: ACPI Specification 6.4, chapters 5 and 16.

use crate::println;
use crate::sync::SpinLock;
use crate::vmm::{map_physical_range, BOOTSTRAP_IDENTITY_LIMIT};
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

/// DMAR DRHD 单元数（QEMU intel-iommu）。0 = 无 IOMMU/未探测到。
static DMAR_UNITS: AtomicUsize = AtomicUsize::new(0);
/// 第一个 DRHD 的寄存器基址（0 = 未探测到）。
static DRHD_BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// VT-d CAP 寄存器快照。
static IOMMU_CAP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Map the physical region holding an ACPI table so it can be dereferenced.
/// Tables below the bootstrap identity aperture (1 GiB) are reachable
/// directly; higher tables (QEMU places them near the top of RAM, e.g.
/// 0x7f77xxxx with -m 2048M) are mapped into the sparse high-half direct map.
/// We cover 2 MiB around the table so header + entry arrays + DSDT all fit.
fn map_table_region(phys: usize) -> *mut u8 {
    let p = phys as u64;
    if p < BOOTSTRAP_IDENTITY_LIMIT {
        return phys as *mut u8;
    }
    let page = p & !(0x1000 - 1);
    map_physical_range(page, 0x200000);
    crate::vmm::phys_ptr::<u8>(p)
}

// -----------------------------------------------------------------------
// RSDP
// -----------------------------------------------------------------------
const RSDP_SIG: &[u8; 8] = b"RSD PTR ";

#[repr(C, packed)]
struct Rsdp {
    signature: [u8; 8],
    checksum: u8,
    oem_id: [u8; 6],
    revision: u8,
    rsdt_addr: u32,
}

fn checksum(ptr: *const u8, len: usize) -> u8 {
    let mut sum: u8 = 0;
    for i in 0..len {
        sum = sum.wrapping_add(unsafe { ptr.add(i).read_volatile() });
    }
    sum
}

/// Search EBDA and BIOS ROM for the RSDP signature.
fn find_rsdp() -> Option<*const Rsdp> {
    // Scan Extended BIOS Data Area (first 1 KiB)
    let ebda_base = unsafe {
        let seg = ptr::read_volatile(0x40E as *const u16) as usize;
        seg << 4
    };
    for addr in (ebda_base..ebda_base + 1024).step_by(16) {
        if let Some(r) = check_rsdp(addr) {
            return Some(r);
        }
    }
    // 扫描高端 BIOS ROM 区域（0xE0000-0xFFFFF）。
    for addr in (0xE0000usize..0x100000).step_by(16) {
        if let Some(r) = check_rsdp(addr) {
            return Some(r);
        }
    }
    None
}

fn check_rsdp(addr: usize) -> Option<*const Rsdp> {
    let p = map_table_region(addr) as *const Rsdp;
    let sig = unsafe { ptr::read_volatile(p as *const [u8; 8]) };
    if &sig != RSDP_SIG {
        return None;
    }
    if checksum(p as *const u8, core::mem::size_of::<Rsdp>()) != 0 {
        return None;
    }
    Some(p)
}

// -----------------------------------------------------------------------
// SDT header (common to all ACPI tables)
// -----------------------------------------------------------------------
#[repr(C, packed)]
struct SdtHeader {
    signature: [u8; 4],
    length: u32,
    revision: u8,
    checksum: u8,
    oem_id: [u8; 6],
    oem_table: [u8; 8],
    oem_rev: u32,
    creator: u32,
    creator_rev: u32,
}

// -----------------------------------------------------------------------
// ACPI Generic Address Structure (12 bytes)
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
#[repr(C, packed)]
struct GenericAddress {
    space_id: u8, // 0 = system memory, 1 = I/O port
    bit_width: u8,
    bit_offset: u8,
    access_size: u8,
    address: u64,
}

// -----------------------------------------------------------------------
// FADT（固定 ACPI 描述表）：读取所需字段。
// -----------------------------------------------------------------------
#[repr(C, packed)]
struct Fadt {
    header: SdtHeader, // 36 bytes
    firmware_ctrl: u32,
    dsdt: u32,
    _reserved1: u8,
    preferred_pm: u8,
    sci_interrupt: u16,
    smi_cmd: u32,
    acpi_enable: u8,
    acpi_disable: u8,
    s4bios_req: u8,
    pstate_cnt: u8,
    pm1a_evt_blk: u32,
    pm1b_evt_blk: u32,
    pm1a_cnt_blk: u32, // offset 64
    pm1b_cnt_blk: u32,
    pm2_cnt_blk: u32,
    pm_tmr_blk: u32,
    gpe0_blk: u32,
    gpe1_blk: u32,
    pm1_evt_len: u8,
    pm1_cnt_len: u8,
    pm2_cnt_len: u8,
    pm_tmr_len: u8,
    gpe0_blk_len: u8,
    gpe1_blk_len: u8,
    gpe1_base: u8,
    cst_cnt: u8,
    p_lvl2_lat: u16,
    p_lvl3_lat: u16,
    flush_size: u16,
    flush_stride: u16,
    duty_offset: u8,
    duty_width: u8,
    day_alrm: u8,
    mon_alrm: u8,
    century: u8,
    iapc_boot_arch: u16,
    _reserved2: u8,
    flags: u32,
    reset_reg: GenericAddress, // offset 116
    reset_value: u8,
    arm_boot_arch: u16,
    fadt_minor: u8,
}

// -----------------------------------------------------------------------
// 最小 AML 扫描：在 DSDT 中查找 \_S5_ 包。
// -----------------------------------------------------------------------

/// Returns (SLP_TYPa, SLP_TYPb) if the \_S5_ object is found.
///
/// ACPI AML encodes the \_S5_ power state object. Different BIOSes use
/// slightly different encodings; we search for both variants and parse
/// the Package opcode with multi-byte PkgLength support.
fn find_s5_in_dsdt(dsdt: *const SdtHeader) -> Option<(u16, u16)> {
    let len = unsafe { ptr::read_volatile(core::ptr::addr_of!((*dsdt).length)) } as usize;
    // Sanity check: DSDT shouldn't be larger than 1 MiB
    if len < core::mem::size_of::<SdtHeader>() || len > 0x100000 {
        return None;
    }
    let data = unsafe { core::slice::from_raw_parts(dsdt as *const u8, len) };

    // We search for the NameOp-prefixed "_S5_" declaration:
    //   0x08 "_S5_" 0x12 ...  (NameOp  + NameSeg + PackageOp)
    // or the RootChar form:
    //   0x5C "_S5_" 0x12 ...  (RootChar + NameSeg + PackageOp)
    // Requiring the leading NameOp/RootChar prevents false-positive matches
    // on string constants or other AML constructs that happen to contain
    // the four bytes "_S5_".
    let tag = b"_S5_";
    let limit = data.len().saturating_sub(12);
    let mut i = 1; // start at 1 so we can look back one byte
    while i < limit {
        // Match the 4-byte tag
        if &data[i..i + 4] != tag {
            i += 1;
            continue;
        }

        // Require the byte before the tag to be NameOp (0x08) or RootChar (0x5C)
        let prefix = data[i - 1];
        if prefix != 0x08 && prefix != 0x5C {
            i += 1;
            continue;
        }

        // After "_S5_" we expect DefPackage opcode 0x12 immediately or after
        // a preceding scope/alias byte (e.g. 0x08 NameOp).
        // Try both offsets: pkg at i+4 and i+5
        for delta in [0usize, 1] {
            let pkg_off = i + 4 + delta;
            if pkg_off >= data.len() {
                continue;
            }
            if data[pkg_off] != 0x12 {
                continue;
            }

            // PkgLength encoding: low 2 bits of first byte tell how many
            // additional bytes follow (0 = 1-byte, 1 = 2-byte, etc.)
            let pkglen_off = pkg_off + 1;
            if pkglen_off >= data.len() {
                continue;
            }
            let pkglen_byte = data[pkglen_off];
            let extra_bytes = (pkglen_byte >> 6) as usize;
            // NumElements byte
            let num_off = pkglen_off + 1 + extra_bytes;
            if num_off >= data.len() {
                continue;
            }
            // First element (SLP_TYPa)
            let slp_a_off = num_off + 1;
            if slp_a_off >= data.len() {
                continue;
            }
            let (slp_a, slp_a_next) = decode_aml_int(data, slp_a_off);
            // Second element (SLP_TYPb)
            let (slp_b, _) = decode_aml_int(data, slp_a_next);
            return Some((slp_a, slp_b));
        }
        i += 1;
    }
    None
}

/// Decode a single AML integer at `off`.  Returns (value, next_offset).
/// Handles: byte prefix 0x0A, word prefix 0x0B, ZeroOp 0x00, OneOp 0x01,
/// and bare byte values (used by older QEMU SeaBIOS AML).
fn decode_aml_int(data: &[u8], off: usize) -> (u16, usize) {
    if off >= data.len() {
        return (0, off);
    }
    match data[off] {
        0x0A if off + 1 < data.len() => (data[off + 1] as u16, off + 2),
        0x0B if off + 2 < data.len() => (
            data[off + 1] as u16 | ((data[off + 2] as u16) << 8),
            off + 3,
        ),
        0x00 => (0, off + 1),     // ZeroOp
        0x01 => (1, off + 1),     // OneOp
        v => (v as u16, off + 1), // bare byte (non-standard but common)
    }
}

// -----------------------------------------------------------------------
// for SMP CPU discovery
// MADT（多 APIC 描述表）。
// -----------------------------------------------------------------------
// MADT header layout (after the 36-byte common SDT header):
//   offset 36: Local APIC physical address (u32)
//   offset 40: Flags (u32)
//   offset 44: variable-length list of interrupt-controller structures,
//              each { type: u8, length: u8, ... }.
//     type 0 = Processor Local APIC { acpi_uid: u8, apic_id: u8, flags: u32 }
//     type 1 = I/O APIC             { id: u8, _res: u8, addr: u32, gsi_base: u32 }
// A CPU is usable if the LAPIC entry's flags bit0 (Enabled) is set.

#[derive(Clone)]
pub struct MadtInfo {
    pub lapic_addr: u32,
    pub apic_ids: Vec<u8>, // enabled CPUs, including the BSP
    pub ioapic_gsi_base: u32,
    pub ioapic_addr: u32,  // 0 = 走 I/O APIC 的 MADT 重定向，非 type1。
    pub irq_overrides: Vec<(u8, u32, u16)>,
    // IRQ 源覆盖项：{bus_irq, gsi, flags}；flags bit0-1 表示极性，bit2-3 表示触发方式。
}

static MADT: SpinLock<Option<MadtInfo>> = SpinLock::new(None);

// -----------------------------------------------------------------------
// Public ACPI state
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
pub struct AcpiInfo {
    pub pm1a_cnt_blk: u32,
    pub pm1b_cnt_blk: u32,
    pub slp_typa: u16,
    pub slp_typb: u16,
    pub reset_reg: GenericAddress,
    pub reset_value: u8,
    pub smi_cmd: u32,
    pub acpi_enable: u8,
    /// FADT 的 PM1a 事件块 / PM 定时器块 I/O 端口（0 = 平台没给）。
    ///
    /// PM Timer 是规范写死 3.579545MHz 的独立硬件计数器，不依赖中断、不定义
    /// 于 TSC 或 LAPIC 的虚拟实现，正好可以当作校准 LAPIC/TSC 的参考时钟
    /// （Linux/Windows 也都这么用）。
    pub pm_tmr_blk: u32,
}

static ACPI: SpinLock<Option<AcpiInfo>> = SpinLock::new(None);

// -----------------------------------------------------------------------
// init ??locate and parse ACPI tables
// -----------------------------------------------------------------------
pub fn init(rsdp_address: Option<u64>) {
    let rsdp = rsdp_address
        .filter(|address| *address != 0)
        .map(|address| map_table_region(address as usize) as *const Rsdp)
        .or_else(find_rsdp);
    let rsdp = match rsdp {
        Some(p) => p,
        None => {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "acpi: RSDP not found");
            return;
        }
    };
    let revision = unsafe { ptr::read_volatile(core::ptr::addr_of!((*rsdp).revision)) };
    let _ = revision;

    let fadt = find_fadt(rsdp);
    if fadt.is_null() {
        crate::dmesg::log(crate::dmesg::LOG_WARN, "acpi: FADT not found");
        return;
    }

    let dsdt_addr = unsafe { ptr::read_volatile(core::ptr::addr_of!((*fadt).dsdt)) };


    let (slp_a, slp_b) = find_s5_in_dsdt(map_table_region(dsdt_addr as usize) as *const SdtHeader)
        .filter(|&(a, _)| a != 0)
        .unwrap_or_else(|| {
            (5, 5)
        });
    let _ = (slp_a, slp_b);

    {
        let info = unsafe {
            AcpiInfo {
                pm1a_cnt_blk: ptr::read_volatile(core::ptr::addr_of!((*fadt).pm1a_cnt_blk)),
                pm1b_cnt_blk: ptr::read_volatile(core::ptr::addr_of!((*fadt).pm1b_cnt_blk)),
                slp_typa: slp_a,
                slp_typb: slp_b,
                reset_reg: ptr::read_unaligned(core::ptr::addr_of!((*fadt).reset_reg)),
                reset_value: ptr::read_volatile(core::ptr::addr_of!((*fadt).reset_value)),
                smi_cmd: ptr::read_volatile(core::ptr::addr_of!((*fadt).smi_cmd)),
                acpi_enable: ptr::read_volatile(core::ptr::addr_of!((*fadt).acpi_enable)),
                pm_tmr_blk: ptr::read_volatile(core::ptr::addr_of!((*fadt).pm_tmr_blk)),
            }
        };
        *ACPI.lock() = Some(info);
    }
    println!("[ACPI] Initialized OK");

    // SMP: discover CPUs / LAPIC base from the MADT (independent of FADT).
    parse_madt(rsdp);
    // IOMMU: DMAR 探测（N1a；真正启用 DMA 翻译在后续阶段）。
    parse_dmar(rsdp);
}

/// DMAR 单元数；0 = 无 IOMMU。
pub fn iommu_units() -> usize {
    DMAR_UNITS.load(Ordering::Relaxed)
}

/// 第一个 DRHD 寄存器基址；0 = 未探测到。
pub fn iommu_drhd_base() -> u64 {
    DRHD_BASE.load(Ordering::Relaxed)
}

/// VT-d CAP 快照；0 = 未探测到。
pub fn iommu_cap() -> u64 {
    IOMMU_CAP.load(Ordering::Relaxed)
}

/// 探测 ACPI DMAR（VT-d）。只统计 DRHD 单元，不启用翻译。
fn parse_dmar(rsdp: *const Rsdp) {
    let dmar = find_table(rsdp, b"DMAR");
    if dmar.is_null() {
        println!("[IOMMU] DMAR absent");
        return;
    }
    let total = unsafe { ptr::read_volatile(core::ptr::addr_of!((*dmar).length)) } as usize;
    let base = dmar as *const u8;
    // SdtHeader(36) + host_address_width(1) + flags(1) + reserved(10)
    let mut off = 36 + 12;
    let mut units = 0usize;
    while off + 4 <= total {
        let ty = unsafe { ptr::read_unaligned(base.add(off) as *const u16) };
        let len = unsafe { ptr::read_unaligned(base.add(off + 2) as *const u16) } as usize;
        if len < 4 || off + len > total {
            break;
        }
        if ty == 0 {
            units += 1; // DRHD
            if units == 1 && off + 16 <= total {
                // DRHD: type u16 | len u16 | flags u8 | size u8 | segment u16 |
                //       register_base u64 | device_scope...
                let gpa = unsafe { ptr::read_unaligned(base.add(off + 8) as *const u64) };
                DRHD_BASE.store(gpa, Ordering::Relaxed);
                if gpa != 0 {
                    let regs = map_table_region(gpa as usize);
                    let cap = unsafe { ptr::read_unaligned(regs.add(0x08) as *const u64) };
                    IOMMU_CAP.store(cap, Ordering::Relaxed);
                    let mgaw = (cap >> 16) & 0x3f;
                    println!("[IOMMU] drhd base={} cap={} mgaw={}", gpa, cap, mgaw);
                }
            }
        }
        off += len;
    }
    DMAR_UNITS.store(units, Ordering::Relaxed);
    println!("[IOMMU] DMAR present units={}", units);
}

/// Walk the RSDT to find a table by its 4-byte signature.
fn find_table(rsdp: *const Rsdp, sig: &[u8; 4]) -> *const SdtHeader {
    let rsdt_addr = unsafe { ptr::read_volatile(core::ptr::addr_of!((*rsdp).rsdt_addr)) } as usize;
    let rsdt = map_table_region(rsdt_addr) as *const SdtHeader;
    let total_len = unsafe { ptr::read_volatile(core::ptr::addr_of!((*rsdt).length)) } as usize;
    let entries = (total_len - core::mem::size_of::<SdtHeader>()) / 4;
    // RSDT entry array: immediately after the 36-byte header. rsdt is the
    // mapped virtual pointer (PHYS_MAP_BASE + phys above the identity
    // aperture), so the array must be reached through that mapped pointer,
    // not through the raw physical address.
    let table_base = (rsdt as usize + core::mem::size_of::<SdtHeader>()) as *const u32;

    for i in 0..entries {
        let entry_addr = unsafe { ptr::read_volatile(table_base.add(i)) } as usize;
        let hdr = map_table_region(entry_addr) as *const SdtHeader;
        let s = unsafe { ptr::read_volatile(hdr as *const [u8; 4]) };
        if &s == sig {
            return hdr;
        }
    }
    core::ptr::null()
}

/// Walk the RSDT to find the FADT ("FACP" signature).
fn find_fadt(rsdp: *const Rsdp) -> *const Fadt {
    find_table(rsdp, b"FACP") as *const Fadt
}

/// Parse the MADT ("APIC" signature) to discover the LAPIC base and CPUs.
/// Falls back to single-CPU (BSP only) when no MADT / no enabled LAPIC entry.
fn parse_madt(rsdp: *const Rsdp) {
    let madt = find_table(rsdp, b"APIC");
    if madt.is_null() {
        crate::dmesg::log(crate::dmesg::LOG_WARN, "acpi: MADT not found, assuming single CPU");
        return;
    }
    let total_len = unsafe { ptr::read_volatile(core::ptr::addr_of!((*madt).length)) } as usize;
    let base = madt as usize;
    // LAPIC physical address at offset 36 (right after the 36-byte SDT header).
    let lapic_addr = unsafe { ptr::read_unaligned((base + 36) as *const u32) };

    let mut apic_ids = Vec::new();
    let mut ioapic_addr: u32 = 0;
    let mut ioapic_gsi_base: u32 = 0;
    let mut irq_overrides: Vec<(u8, u32, u16)> = Vec::new();
    // Interrupt-controller structures start at offset 44.
    let mut off = 44usize;
    while off + 2 <= total_len {
        let etype = unsafe { ptr::read_volatile((base + off) as *const u8) };
        let elen = unsafe { ptr::read_volatile((base + off + 1) as *const u8) } as usize;
        if elen < 2 {
            break;
        } // malformed ??avoid infinite loop
        let processor = match etype {
            0 if elen >= 8 => {
                // Processor Local APIC: { type, len, acpi_uid, apic_id, flags:u32 }
                let apic_id = unsafe { ptr::read_volatile((base + off + 3) as *const u8) } as u32;
                let flags = unsafe { ptr::read_unaligned((base + off + 4) as *const u32) };
                Some((apic_id, flags))
            }
            9 if elen >= 16 => {
                // Processor Local x2APIC: { type, len, reserved:u16,
                // x2apic_id:u32, flags:u32, uid:u32 }. QEMU exposes this
                // entry type when x2APIC is enabled for multiple vCPUs.
                let apic_id = unsafe { ptr::read_unaligned((base + off + 4) as *const u32) };
                let flags = unsafe { ptr::read_unaligned((base + off + 8) as *const u32) };
                Some((apic_id, flags))
            }
            1 if elen >= 12 => {
                // I/O APIC: { type, len, id:u8, _res:u8, addr:u32, gsi_base:u32 }
                if ioapic_addr == 0 {
                // 鍙彇绗竴 ?I/O APIC锛圦EMU q35 鍙湁涓€涓紝GSI ??0 璧凤級 ??
                    ioapic_addr = unsafe { ptr::read_unaligned((base + off + 4) as *const u32) };
                    ioapic_gsi_base = unsafe { ptr::read_unaligned((base + off + 8) as *const u32) };
                }
                None
            }
            2 if elen >= 10 => {
                // IRQ source override: { type, len, bus:u8, irq:u8, gsi:u32, flags:u16 }
                // Q35 兼容：IRQ0→IRQ2（level, active-high）等。IOAPIC 路由必须按此表触发。
                let irq = unsafe { ptr::read_volatile((base + off + 3) as *const u8) };
                // 按此表触发，否则中断不投递或风暴。
                let gsi = unsafe { ptr::read_unaligned((base + off + 4) as *const u32) };
                let flags = unsafe { ptr::read_unaligned((base + off + 8) as *const u16) };
                irq_overrides.push((irq, gsi, flags));
                None
            }
            _ => None,
        };
        if let Some((apic_id, flags)) = processor {
            if flags & 1 != 0 && apic_id <= u8::MAX as u32 {
                let apic_id = apic_id as u8;
                if !apic_ids.contains(&apic_id) {
                    apic_ids.push(apic_id);
                }
            }
        }
        off += elen;
    }
    if apic_ids.is_empty() {
        apic_ids.push(0);
    } // safety: at least the BSP

    *MADT.lock() = Some(MadtInfo {
        lapic_addr,
        apic_ids,
        ioapic_addr,
        ioapic_gsi_base,
        irq_overrides,
    });
}

/// APIC IDs of all enabled CPUs (index 0 is the BSP as listed by firmware).
pub fn cpu_apic_ids() -> Vec<u8> {
    match *MADT.lock() {
        Some(ref m) => m.apic_ids.clone(),
        None => Vec::new(),
    }
}

/// LAPIC MMIO physical base (0 if MADT was not parsed).
pub fn lapic_addr() -> u32 {
    MADT.lock().as_ref().map(|m| m.lapic_addr).unwrap_or(0)
}

/// I/O APIC MMIO physical base (0 if MADT absent or has no I/O APIC entry).
pub fn ioapic_addr() -> u32 {
    MADT.lock().as_ref().map(|m| m.ioapic_addr).unwrap_or(0)
}

/// I/O APIC global-system-interrupt base (usually 0 on q35).

/// Look up the IRQ-source override for a legacy bus IRQ.
/// Returns (gsi, flags) when the MADT overrides it.
pub fn irq_override(irq: u8) -> Option<(u32, u16)> {
    let guard = MADT.lock();
    let m = guard.as_ref()?;
    m.irq_overrides.iter().find(|(i, _, _)| *i == irq).map(|(_, g, f)| (*g, *f))
}

/// Number of enabled CPUs (1 if MADT absent).
pub fn cpu_count() -> usize {
    MADT.lock().as_ref().map(|m| m.apic_ids.len()).unwrap_or(1)
}

// -----------------------------------------------------------------------
// Power-off  (ACPI S5 / SLP_EN)
// -----------------------------------------------------------------------
/// 读取 PM Timer 当前计数（FADT PM1_TMR 块，32 位、自由运行）。
///
/// 速率是 ACPI 规范写死的 3.579545 MHz（10ms = 35795 tick），与中断、
/// TSC、LAPIC 的虚拟实现完全无关，是校准其它时钟的可靠参考。
/// 平台没有给这块（pm_tmr_blk == 0）时返回 None。
pub fn pm_timer_read() -> Option<u32> {
    let blk = {
        let guard = ACPI.lock();
        match *guard {
            Some(i) => i.pm_tmr_blk,
            None => 0,
        }
    };
    if blk == 0 {
        return None;
    }
    Some(unsafe { crate::io::inl(blk as u16) })
}

/// 自旋等待 PM Timer 前进 `ticks`（1 tick ≈ 279.37ns）。
///
/// 用硬件计数器当墙钟：即使在 TCG 里 `io_wait`/忙等时长不可预测，
/// PM Timer 的计数也稳定；超时上限只用于防止平台把它做死。
pub fn pm_wait_ticks(ticks: u32) -> bool {
    let t0 = match pm_timer_read() {
        Some(v) => v,
        None => return false,
    };
    for _ in 0..50_000_000u32 {
        let t = match pm_timer_read() {
            Some(v) => v,
            None => return false,
        };
        // 32 位自由运行：用 wrapping_sub 判进度。
        if t.wrapping_sub(t0) >= ticks {
            return true;
        }
    }
    false
}

// -----------------------------------------------------------------------
pub fn power_off() -> ! {
    println!("System is shutting down...");
    let info = {
        let guard = ACPI.lock();
        match *guard {
            Some(i) => i,
            None => {
                qemu_shutdown();
            }
        }
    };

    // Ensure ACPI mode is active (SCI_EN = bit 0 of PM1a_CNT must be 1).
    let pm1a_cur = unsafe { crate::io::inw(info.pm1a_cnt_blk as u16) };
    let sci_en = pm1a_cur & 1;

    if sci_en == 0 {
        if info.smi_cmd != 0 && info.acpi_enable != 0 {
            // Legacy path: ask firmware to switch ACPI mode via SMI command.
            unsafe { crate::io::outb(info.smi_cmd as u16, info.acpi_enable); }
            for _ in 0..10000 {
                if unsafe { crate::io::inw(info.pm1a_cnt_blk as u16) } & 1 != 0 {
                    break;
                }
                unsafe { crate::io::io_wait(); }
            }
        } else {
            // UEFI / QEMU path: write SCI_EN=1 directly into PM1a_CNT.
            // On QEMU q35 the ICH9-PM allows this; it clears reserved bits.
            unsafe { crate::io::outw(info.pm1a_cnt_blk as u16, pm1a_cur | 1); }
        }
    }

    // Disable interrupts before writing sleep registers
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }

    // SLP_EN = bit 13, SLP_TYP = bits 12:10
    let slp_val_a = ((info.slp_typa & 0x7) as u16) << 10 | (1u16 << 13);
    unsafe {
        crate::io::outw(info.pm1a_cnt_blk as u16, slp_val_a);
    }

    if info.pm1b_cnt_blk != 0 {
        let slp_val_b = ((info.slp_typb & 0x7) as u16) << 10 | (1u16 << 13);
        unsafe {
            crate::io::outw(info.pm1b_cnt_blk as u16, slp_val_b);
        }
    }

    // If ACPI didn't respond, try QEMU debug-exit as a last resort
    unsafe {
        crate::io::outw(0x604, 0x2000);
    }
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}

// -----------------------------------------------------------------------

/// System reset (reboot). 顺序遵循 ACPI 规范:
///   1. FADT Reset Register(FADT v2+,最常见是 I/O 端口 0xCF9)
///   2. PCI Reset Control 0xCF9(先 SYS_RST 再 RST_CPU)
///   3. 8042 键盘控制器 0xFE 脉冲
///   4. 三重故障(空 IDT + int3)兜底
pub fn reboot() -> ! {
    println!("System is rebooting...");

    // 1) ACPI FADT Reset Register(I/O space 才在这里处理;MMIO 复位寄存器
    //    在 QEMU/OVMF 上不存在,直接走后面的兜底)。
    let reset = {
        let guard = ACPI.lock();
        guard.as_ref().map(|i| (i.reset_reg.space_id, i.reset_reg.address, i.reset_value))
    };
    if let Some((space, addr, value)) = reset {
        if value != 0 && addr != 0 && space == 1 {
            unsafe { crate::io::outb(addr as u16, value) };
            for _ in 0..100 {
                unsafe { crate::io::io_wait() };
            }
        }
    }

    // 2) PCI reset control: 0x02 = SYS_RST, 0x06 = SYS_RST|RST_CPU。
    unsafe {
        crate::io::outb(0xCF9, 0x02);
        crate::io::io_wait();
        crate::io::outb(0xCF9, 0x06);
    }

    // 3) 8042 键盘控制器 CPU reset line。
    unsafe {
        for _ in 0..10000 {
            if (crate::io::inb(0x64) & 0x02) == 0 {
                break;
            }
            crate::io::io_wait();
        }
        crate::io::outb(0x64, 0xFE);
    }

    // 4) 三重故障兜底:清空 IDT 后触发中断,CPU 必然复位。
    #[repr(C, packed)]
    struct Idtr {
        limit: u16,
        base: u64,
    }
    let idtr = Idtr { limit: 0, base: 0 };
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
        core::arch::asm!("lidt [{}]", in(reg) &idtr, options(readonly, nostack, preserves_flags));
        core::arch::asm!("int3", options(nomem, nostack));
    }
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}

/// QEMU ISA debug-exit shutdown (iobase=0x604, magic=0x2000).
fn qemu_shutdown() -> ! {
    unsafe {
        crate::io::outw(0x604, 0x2000);
    }
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}
