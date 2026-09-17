// src/acpi.rs 闁?ACPI power-management for protected-mode kernels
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
use crate::vmm::{map_physical_range, BOOTSTRAP_IDENTITY_LIMIT, PHYS_MAP_BASE};
use alloc::vec::Vec;
use core::ptr;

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
    (PHYS_MAP_BASE + p) as *mut u8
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
    // Scan upper BIOS ROM (0xE0000闁?xFFFFF)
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
// FADT (Fixed ACPI Description Table) 闁?fields we need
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
// Minimal AML scan 闁?find \_S5_ package in DSDT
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
// MADT (Multiple APIC Description Table) 闁?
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
    pub ioapic_addr: u32,  // 0 = 闁?I/O APIC闁挎稑婀DT 缂傚倸鎼妵鎴﹀箣閺嶃劍寮撻柛娆愬灩楠?type1闁?
    pub irq_overrides: Vec<(u8, u32, u16)>,
    // IRQ source override 閻炴侗鐓夌槐鐨梑us_irq, gsi, flags}闁挎稑娼歭ags bit0-1 闁哄鐒﹂埀顑讲鍋撴稊顧痶2-3 閻熸瑱绠戣ぐ鍌炴晬?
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
}

static ACPI: SpinLock<Option<AcpiInfo>> = SpinLock::new(None);

// -----------------------------------------------------------------------
// init 闁?locate and parse ACPI tables
// -----------------------------------------------------------------------
pub fn init(rsdp_address: Option<u64>) {
    let rsdp = rsdp_address
        .filter(|address| *address != 0)
        .map(|address| map_table_region(address as usize) as *const Rsdp)
        .or_else(find_rsdp);
    let rsdp = match rsdp {
        Some(p) => p,
        None => {
            println!("[ACPI] RSDP not found");
            return;
        }
    };
    let revision = unsafe { ptr::read_volatile(core::ptr::addr_of!((*rsdp).revision)) };
    let _ = revision;

    let fadt = find_fadt(rsdp);
    if fadt.is_null() {
        println!("[ACPI] FADT not found");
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
            }
        };
        *ACPI.lock() = Some(info);
    }
    println!("[ACPI] Initialized OK");

    // SMP: discover CPUs / LAPIC base from the MADT (independent of FADT).
    parse_madt(rsdp);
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
        println!("[ACPI] MADT not found 闁?assuming single CPU");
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
        } // malformed 闁?avoid infinite loop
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
                // 闁告瑯浜滆ぐ鍥╃箔椤戣法顏卞☉?I/O APIC闁挎稑婀‥MU q35 闁告瑯浜濆﹢浣圭▔閳ь剚绋夐搴ｇGSI 濞?0 閻犙冨殩缁辨岸濡?
                    ioapic_addr = unsafe { ptr::read_unaligned((base + off + 4) as *const u32) };
                    ioapic_gsi_base = unsafe { ptr::read_unaligned((base + off + 8) as *const u32) };
                }
                None
            }
            2 if elen >= 10 => {
                // IRQ source override: { type, len, bus:u8, irq:u8, gsi:u32, flags:u16 }
                // Q35 闁稿繒顭堥悗鐑芥晬濞嗙碀Q0闁愁偅澧盨I2闁挎稑娼vel, active-high闁挎稑顦遍悺鎴﹀Υ娓氱ǒAPIC 閻犱警鍨抽弫杈疀閸涙番鈧?
                let irq = unsafe { ptr::read_volatile((base + off + 3) as *const u8) };
                // 闁圭顦伴婵堟偘閵婎煈鍟庨柡瀣╃劍閳?閻熸瑱绠戣ぐ鍌炴晬鐏炶姤鍎婇柛鎺撶懁閼垫垿寮婵堢憹闁硅埖娲熼埀顒佸笚閸ㄣ劍顦版惔銏＄樄闁?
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

    if ioapic_addr != 0 {
        println!(
            "[ACPI] MADT: LAPIC @ {:#010x}, {} CPU(s) enabled, I/O APIC @ {:#010x} (GSI base {})",
            lapic_addr,
            apic_ids.len(),
            ioapic_addr,
            ioapic_gsi_base
        );
        for (irq, gsi, flags) in &irq_overrides {
            println!(
                "[ACPI] MADT: IRQ source override IRQ{} -> GSI{} flags={:#x}",
                irq, gsi, flags
            );
        }
    } else {
        println!(
            "[ACPI] MADT: LAPIC @ {:#010x}, {} CPU(s) enabled, no I/O APIC",
            lapic_addr,
            apic_ids.len()
        );
    }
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
pub fn ioapic_gsi_base() -> u32 {
    MADT.lock().as_ref().map(|m| m.ioapic_gsi_base).unwrap_or(0)
}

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
pub fn power_off() -> ! {
    println!("[ACPI] Initiating system power-off (S5)...");
    let info = {
        let guard = ACPI.lock();
        match *guard {
            Some(i) => i,
            None => {
                println!("[ACPI] Not initialised 闁?QEMU fallback");
                qemu_shutdown();
            }
        }
    };

    println!(
        "[ACPI] PM1a={:#x} PM1b={:#x} SLP_TYPa={:#x} SLP_TYPb={:#x}",
        info.pm1a_cnt_blk, info.pm1b_cnt_blk, info.slp_typa, info.slp_typb
    );

    // Ensure ACPI mode is active (SCI_EN = bit 0 of PM1a_CNT must be 1).
    let pm1a_cur = unsafe { crate::io::inw(info.pm1a_cnt_blk as u16) };
    let sci_en = pm1a_cur & 1;
    println!("[ACPI] PM1a_CNT current={:#x} SCI_EN={}", pm1a_cur, sci_en);

    if sci_en == 0 {
        if info.smi_cmd != 0 && info.acpi_enable != 0 {
            // Legacy path: ask firmware to switch ACPI mode via SMI command.
            println!("[ACPI] Enabling ACPI mode via SMI cmd {:#x} val={:#x}...",
                info.smi_cmd, info.acpi_enable);
            unsafe { crate::io::outb(info.smi_cmd as u16, info.acpi_enable); }
            let mut ok = false;
            for _ in 0..10000 {
                if unsafe { crate::io::inw(info.pm1a_cnt_blk as u16) } & 1 != 0 {
                    ok = true;
                    break;
                }
                unsafe { crate::io::io_wait(); }
            }
            if !ok {
                println!("[ACPI] Warning: SCI_EN did not set via SMI");
            }
        } else {
            // UEFI / QEMU path: write SCI_EN=1 directly into PM1a_CNT.
            // On QEMU q35 the ICH9-PM allows this; it clears reserved bits.
            println!("[ACPI] Enabling ACPI mode by writing SCI_EN directly...");
            unsafe { crate::io::outw(info.pm1a_cnt_blk as u16, pm1a_cur | 1); }
            let after = unsafe { crate::io::inw(info.pm1a_cnt_blk as u16) };
            println!("[ACPI] PM1a_CNT after SCI_EN write: {:#x}", after);
        }
    }

    // Disable interrupts before writing sleep registers
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }

    // SLP_EN = bit 13, SLP_TYP = bits 12:10
    let slp_val_a = ((info.slp_typa & 0x7) as u16) << 10 | (1u16 << 13);
    println!(
        "[ACPI] Writing {:#x} to PM1a_CNT ({:#x})",
        slp_val_a, info.pm1a_cnt_blk
    );
    unsafe {
        crate::io::outw(info.pm1a_cnt_blk as u16, slp_val_a);
    }

    if info.pm1b_cnt_blk != 0 {
        let slp_val_b = ((info.slp_typb & 0x7) as u16) << 10 | (1u16 << 13);
        println!(
            "[ACPI] Writing {:#x} to PM1b_CNT ({:#x})",
            slp_val_b, info.pm1b_cnt_blk
        );
        unsafe {
            crate::io::outw(info.pm1b_cnt_blk as u16, slp_val_b);
        }
    }

    // If ACPI didn't respond, try QEMU debug-exit as a last resort
    println!("[ACPI] S5 write done 闁?if still running, trying QEMU fallback...");
    unsafe {
        crate::io::outw(0x604, 0x2000);
    }
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}

// -----------------------------------------------------------------------
// System reset
// -----------------------------------------------------------------------
pub fn reset() -> ! {
    println!("[ACPI] System reset...");
    if let Some(info) = *ACPI.lock() {
        let space_id = info.reset_reg.space_id;
        let addr = info.reset_reg.address;
        if space_id == 1 && addr != 0 {
            unsafe {
                crate::io::outb(addr as u16, info.reset_value);
            }
        }
    }
    // Keyboard controller fallback
    unsafe {
        crate::io::outb(0x64, 0xFE);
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
