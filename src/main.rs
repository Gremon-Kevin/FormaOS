// src/main.rs 閳?kernel entry point (x86_64 long mode, no_std)
#![no_std]
#![no_main]
#![allow(clippy::missing_safety_doc)]
#![feature(abi_x86_interrupt)]
#![feature(alloc_error_handler)]
extern crate alloc;
use core::arch::global_asm;

// UEFI hands the loader-neutral BootInfo pointer to `_start` in RDI.
// Keep this minimal entry stub until Rust can own the initial stack itself.
global_asm!(
    ".intel_syntax noprefix",
    ".global _start",
    ".code64",
    "_start:",
    "cli",
    // VGA 直 ??'K' 证 ??_start 已执行（??5 格） ?恒等映射??0xB8000 可直接写
    "lea rsp, [rip + stack_top]",
    "xor rbp, rbp",
    "call kernel_main_boot_info",
    "99: hlt",
    "jmp 99b",
    ".section .bss",
    ".align 16",
    "stack_bottom:",
    // RedoxFS performs nested metadata/tree reads before the first process
    // receives its dedicated kernel stack.  The former 64 KiB bootstrap stack
    // overflowed during directory lookup and corrupted adjacent kernel state.
    // `.zero` is required here: LLVM rejects a `.bss` fragment whose fill is
    // implicit (it is treated as potentially non-zero in release builds).
    ".zero 524288",
    "stack_top:",
    // `global_asm!` fragments share assembler state. Restore `.text` so later
    // context-switch assembly is not accidentally emitted into `.bss`.
    ".text",
    ".att_syntax prefix",
);

// 閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡?// Kernel Core
// 閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓
//  arch/
//   io          低 ??I/O 端口（inb/outb??//   vga         VGA 文本模式驱 ??+ print!/println! ??//   gdt         全局描述符表（GDT / TSS??//   percpu      per-CPU 状态（GS-base，内核栈指针 ?//   idt         中 ??异常描述符表、trap_common、syscall/sysret
//   acpi        ACPI 解析（RSDP→RSDT→FADT/MADT??//   apic        本 ??APIC（BSP 软启用，INIT-SIPI-SIPI??//   smp         对称多处理：AP ??trampoline 启 ??& park
//  memory/
//   mem         閻椻晝鎮婇崘鍛摠鐢啫鐪敮鎼佸櫤
//   heap        内核堆分配器（bump + freelist??//   pmm         物理内存帧分配 ??
//   vmm         虚拟内存管理 ? 级页表、用??内核地址空 ??
//  scheduler/
//   sched       调度器：抢占轮转、enter_user（iretq）、yield
//  sync/
//   spinlock    自旋锁（关中 ?+ 未 ??CAS??//   mutex       睡眠互斥锁（可阻塞 ??
//   rwlock      读写 ?//   once        一次性初始 ??
#[path = "core/arch/acpi.rs"]
// 閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡?
mod acpi;
#[path = "core/arch/apic.rs"]
mod apic;
#[path = "core/boot/boot_info.rs"]
mod boot_info;
#[path = "core/security/entropy.rs"]
mod entropy;
#[path = "core/arch/gdt.rs"]
mod gdt;
#[path = "core/arch/ioapic.rs"]
mod ioapic;
#[path = "core/memory/heap.rs"]
mod heap;
#[path = "core/arch/idt.rs"]
mod idt;
#[path = "core/arch/io.rs"]
mod io;
#[path = "core/memory/mem.rs"]
mod mem;
#[path = "core/arch/percpu.rs"]
mod percpu;
#[path = "core/memory/pmm.rs"]
mod pmm;
#[path = "core/arch/smp.rs"]
mod smp;
#[path = "core/dmesg.rs"]
mod dmesg;
#[path = "core/err.rs"]
mod err;
#[path = "core/klog.rs"]
mod klog;
#[path = "core/oom.rs"]
mod oom;
#[path = "core/sync/mod.rs"]
mod sync;
#[path = "core/timer.rs"]
mod timer;
#[path = "modules/graphics/font_8x16.rs"]
mod font_8x16;
#[path = "modules/graphics/vga.rs"]
mod vga;
#[path = "core/memory/vmm.rs"]
mod vmm;

// 閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡?// Subsystems
// 閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓
//  process/
//   process     进程表：spawn/fork/reap/signal/exec 状态机
//   elf         ELF64 加载器：段映 ???LoadedElf
//  vfs/
//   inode       VFS inode 抽象（InodeKind + Inode 描述符）
//   file        VFS File 对象（FileBackend + 打开状态）
//   filesystem  FileSystem trait（所 ?FS 实现的统一接口 ?//   mount       挂载点表（路径前 ????后端路由??//   redoxfs     RedoxFS persistent filesystem adapter
//   procfs      合成只读文件系统 /State/proc（兼容别 ?/proc??//   fs_driver   FsDriver/FileSystem trait + FsBackend 多路复用??//   vfs         POSIX VFS 层：fd 表、路径解析、open/read/write/??//  ipc/
//   pipe        匿名管道（环形缓冲 ??+ 阻 ??read/write??//  security/    （预留：credentials / capabilities??//  syscall/
#[path = "subsystem/process/elf.rs"]
//   syscall     系统调用分派（int 0x80 / syscall/sysret??// ══════════════════════════════════════════════════════════════════════════ ?
mod elf;
#[path = "subsystem/vfs/file.rs"]
mod file;
#[path = "subsystem/vfs/filesystem.rs"]
mod filesystem;
#[path = "subsystem/vfs/fs_driver.rs"]
mod fs_driver;
#[path = "subsystem/vfs/service_fs.rs"]
mod service_fs;
#[path = "subsystem/vfs/inode.rs"]
mod inode;
#[path = "subsystem/ipc/namespace.rs"]
pub mod ipc_namespace;
#[path = "subsystem/ipc/pipe.rs"]
pub mod pipe;
#[path = "subsystem/ipc/pty.rs"]
pub mod pty;
#[path = "subsystem/ipc/timerfd.rs"]
pub mod timerfd;
#[path = "subsystem/ipc/port.rs"]
pub mod ipc_port;
#[path = "subsystem/ipc/shm.rs"]
pub mod ipc_shm;
#[path = "subsystem/ipc/signal.rs"]
pub mod ipc_signal;

// IPC sub-namespace lives in subsystem/ipc/mod.rs. The direct compatibility
// modules above stay public because existing syscall code uses those paths.
#[path = "subsystem/ipc/mod.rs"]
pub mod ipc;
#[path = "subsystem/process/process.rs"]
mod process;
#[path = "modules/filesystem/procfs.rs"]
mod procfs;
#[path = "modules/filesystem/block.rs"]
mod block;
#[path = "modules/filesystem/redoxfs_disk.rs"]
mod redoxfs_disk;
#[path = "modules/filesystem/redoxfs_fs.rs"]
mod redoxfs_fs;
#[path = "core/scheduler/sched.rs"]
mod sched;
#[path = "subsystem/security.rs"]
mod security;
#[path = "subsystem/syscall/syscall.rs"]
mod syscall;
#[path = "subsystem/vfs/vfs.rs"]
mod vfs;

// 閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡鎰ㄦ櫜閳烘劏鏅查埡?// Modules
// 閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓閳光偓
//  driver/
//   keyboard    PS/2 键盘驱动（扫描码 ??KeyEvent ??VT100 字节流）
//   time        PIT 计时器（100 Hz tick?? CMOS RTC 读 ??
//  graphics/
#[path = "modules/driver/ahci.rs"]
//   vga         VGA 文本模式驱 ??+ print!/println! 宏（ ?mod vga 声明 ?// ══════════════════════════════════════════════════════════════════════════ ?
mod ahci;
#[path = "modules/driver/virtio_gpu.rs"]
mod virtio_gpu;
#[path = "modules/driver/virtio_blk.rs"]
mod virtio_blk;
#[path = "modules/driver/keyboard.rs"]
mod keyboard;
#[path = "modules/driver/time.rs"]
mod time;
#[path = "modules/driver/mod.rs"]
mod driver;
#[path = "modules/debug/mod.rs"]
mod debug;

use core::panic::PanicInfo;

fn enable_user_sse() {
    unsafe {
        let mut cr0: u64;
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nostack, nomem, preserves_flags));
        // Enable native x87 operation and numeric error reporting.
        cr0 &= !(1 << 2); // EM
        cr0 |= (1 << 1) | (1 << 5); // MP | NE
        // Set TS so the first FPU/SSE use in any thread triggers #NM (lazy save).
        cr0 |= 1 << 3; // TS
        core::arch::asm!("mov cr0, {}", in(reg) cr0, options(nostack, nomem, preserves_flags));

        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        // OSFXSR and OSXMMEXCPT are required before ring-3 SSE instructions.
        cr4 |= (1 << 9) | (1 << 10);
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem, preserves_flags));
    }
}

/// Loader-neutral entry point for UEFI and other native bootloaders.
///
/// `info` must remain valid until early PMM initialization has completed.
#[no_mangle]
pub extern "sysv64" fn kernel_main_boot_info(info: *const boot_info::BootInfo) -> ! {
    kernel_main_impl(info)
}


struct AhciBlock;
impl block::BlockDev for AhciBlock {
    fn read_sectors(&self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), ()> {
        ahci::read_sectors(lba, count as u8, buf)
    }
    fn write_sectors(&self, lba: u64, count: u32, buf: &[u8]) -> Result<(), ()> {
        ahci::write_sectors(lba, count as u8, buf)
    }
    fn disk_sectors(&self) -> u64 { 0 }
}
struct VirtioBlkBlock;
impl block::BlockDev for VirtioBlkBlock {
    fn read_sectors(&self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), ()> {
        virtio_blk::read_sectors(lba, count, buf)
    }
    fn write_sectors(&self, lba: u64, count: u32, buf: &[u8]) -> Result<(), ()> {
        virtio_blk::write_sectors(lba, count, buf)
    }
    fn disk_sectors(&self) -> u64 { virtio_blk::disk_sectors() }
}

extern "C" fn ahci_boot_worker() {
    #[cfg(feature = "redoxfs")]
    {
        print!("[WORKER] virtio-blk... ");
        match virtio_blk::init() {
            Ok(()) => {
                println!("OK");
                driver::driver_set_state(
                    driver::driver_register(b"virtio_blk", driver::DeviceClass::Block),
                    driver::DriverState::Ready,
                );
            }
            Err(()) => println!("absent"),
        }
        print!("[WORKER] AHCI... ");
        match ahci::init() {
            Ok(()) => {
                println!("OK");
                idt::serial_line("[WORKER] AHCI ready");
                driver::driver_set_state(
                    driver::driver_register(b"ahci", driver::DeviceClass::Block),
                    driver::DriverState::Ready,
                );
            }
            Err(()) => {
                println!("failed");
                idt::serial_line("[WORKER] AHCI initialization failed");
                let slot = driver::driver_register(b"ahci", driver::DeviceClass::Block);
                driver::driver_set_state(slot, driver::DriverState::Faulted);
            }
        }
    }
    #[cfg(feature = "redoxfs")]
    redoxfs_disk::gpt_probe();
    match redoxfs_fs::mount() {
        Ok(()) => {
            println!("[RedoxFS] Mounted OK");
            idt::serial_line("[RedoxFS] Mounted OK");
            // Flush boot console log to /State/boot.log (pre-created in rootfs).
            let log = vga::boot_log_take();
            let nid = redoxfs_fs::resolve_node_id("/State/boot.log");
            if nid != 0 && !log.is_empty() {
                redoxfs_fs::write_at_by_node_id(nid, 0, log);
            }
        }
        Err(e) => {
            println!("[RedoxFS] Mount warning: {:?}", e);
            idt::serial_line("[RedoxFS] Mount failed");
        }
    }
    sched::kernel_worker_return();
}

fn kernel_main_impl(info: *const boot_info::BootInfo) -> ! {
    // 最早的诊断输出：直??VGA，证 ?kernel_main 已被调用
    unsafe {
        let vga = 0xB8000 as *mut u16;
        *vga.add(6) = 0x0700 | b'M' as u16; // col 6: 'M'
        *vga.add(7) = 0x0700 | b'A' as u16; // col 7: 'A'
        *vga.add(8) = 0x0700 | b'I' as u16; // col 8: 'I'
        *vga.add(9) = 0x0700 | b'N' as u16; // col 9: 'N'
    }
    vga::WRITER.get().clear();
    vga::WRITER
        .get()
        .set_colour(vga::Colour::LightGreen, vga::Colour::Black);
    println!("  +-----------------------------------------+");
    println!("  |  FormaOS  --  x86_64 bare-metal kernel  |");
    println!("  +-----------------------------------------+");
    vga::WRITER
        .get()
        .set_colour(vga::Colour::White, vga::Colour::Black);
    println!();

    print!("[BOOT] GDT... ");
    gdt::init();
    percpu::init_bsp();
    enable_user_sse();
    vmm::enable_pcid();
    vmm::enable_smep();
    vmm::enable_nxe();
    vmm::detect_smap();
    println!("OK (ring 0/3 + TSS + per-CPU)");

    print!("[BOOT] IDT... ");
    idt::init();
    idt::init_syscall();
    println!("OK (int 0x80 + syscall/sysret)");
    idt::serial_line("[BOOT] native handoff accepted");

    // ExitBootServices does not promise that the firmware page tables remain
    // suitable for kernel use. Install the kernel-owned bootstrap mappings
    // before touching BootInfo, the allocator, or any other relocated state.
    vmm::init();
    vmm::init_pat();
    idt::serial_line("[BOOT] VMM initialized");

    heap::init();
    idt::serial_line("[BOOT] heap initialized");

    time::init_pit();
    time::boot_start();
    idt::serial_line("[BOOT] PIT initialized");
    // ── 驱动登记（统一设备表，DSM 枚举数据源）─ ??
    driver::driver_set_state(driver::driver_register(b"time", driver::DeviceClass::Timer), driver::DriverState::Ready);
    driver::driver_set_state(driver::driver_register(b"console", driver::DeviceClass::Console), driver::DriverState::Ready);
    driver::driver_set_state(driver::driver_register(b"ps2kbd", driver::DeviceClass::Keyboard), driver::DriverState::Ready);
    let dt = time::DateTime::read();
    dt.print();

    print!("[BOOT] PMM... ");
    if info.is_null() || !unsafe { (*info).is_valid() } {
        if !info.is_null() {
            let info = unsafe { &*info };
            idt::serial_hex_line("[BOOT] BootInfo version=", info.version as u64);
            idt::serial_hex_line("[BOOT] BootInfo size=", info.size as u64);
            idt::serial_hex_line("[BOOT] BootInfo map=", info.memory_map as u64);
            idt::serial_hex_line("[BOOT] BootInfo entries=", info.memory_map_len as u64);
            idt::serial_hex_line("[BOOT] BootInfo kernel start=", info.kernel_phys_start);
            idt::serial_hex_line("[BOOT] BootInfo kernel end=", info.kernel_phys_end);
        }
        println!("no usable boot info");
        loop {
            unsafe { core::arch::asm!("hlt") }
        }
    }
    unsafe { pmm::init(&*info) };
    idt::serial_line("[BOOT] PMM initialized");

    let seed = unsafe { (*info).entropy_seed };
    let strong_entropy =
        unsafe { ((*info).loader_flags & boot_info::BOOT_INFO_ENTROPY_VALID) != 0 };
    entropy::init(seed, strong_entropy);
    idt::serial_line("[BOOT] entropy initialized");
    pmm::enable_high_memory();
    heap::enable_expansion();
    driver::kbdchan::init();
    // 键盘共享帧：必须 ?PMM 就绪（含高内存）之后分配低地址帧 ?
    driver::uartchan::init();
    if vga::enable_framebuffer(unsafe { &*info }) {
        idt::serial_line("[BOOT] GOP console enabled");
    }

    // ACPI 表访问在表地址高于 bootstrap identity 1 GiB 时（ ?-m 2048M??    // RSDP/DSDT 落在内存顶附近）需要经稀疏物理映射分配页表页，必须 ??
    // PMM 就绪（含高内??region）之后再解析 ?
print!("[BOOT] ACPI... ");
    let acpi_rsdp = if !info.is_null() && unsafe { (*info).is_valid() } {
        let boot_info = unsafe { &*info };
        if boot_info.loader_flags & boot_info::BOOT_INFO_ACPI_VALID != 0 {
            Some(boot_info.acpi_rsdp)
        } else {
            None
        }
    } else {
        None
    };
    acpi::init(acpi_rsdp);
    idt::serial_line("[BOOT] ACPI initialized");

    time::calibrate_tsc();
    // SMP: 启 ??BSP ??LAPIC，再 INIT-SIPI-SIPI 启动 ?park 所??AP 核 ??    // 必须在页表就??vmm::init)之后、进??/bin/init(下 ??enter_user 不返 ?之前 ?    // P6: ??PIT 递减计数校准 TSC（须 ?AP 启动前、单核下完成） ?
    print!("[BOOT] SMP... ");
    apic::init_bsp();
    ioapic::init();
    // P6-1c: IOAPIC 接 ??legacy 外设中断（键 ?串 ??直通备胎）??259 全屏蔽 ?    // 必须 ?IDT（向量已装） ?LAPIC（EOI 机制）就绪后调用??
    smp::start_aps();
    apic::init_bsp_timer();
    // P6: BSP 改由本 ??APIC one-shot 驱动调度（tickless）；IF 尚未打开??    // 第一 ?vector 40 会延迟到 enter_user 之后才触发 ?

    // No scheduler state or user trap frame exists yet. Keep IRQ0 masked
    // while mounting the root filesystem.
    unsafe {
        core::arch::asm!("cli");
    }
    idt::serial_line("[BOOT] pipe init begin");
    pipe::init();
    idt::serial_line("[BOOT] pipe init done");
    ipc::init();
    idt::serial_line("[BOOT] process init begin");
    process::init();
    idt::serial_line("[BOOT] process init done");

    // Boot storage work runs on a real kernel-only context and stack.  It
    // cannot return through the user iret path; the trampoline switches back
    // to this bootstrap context after mounting the root filesystem.
    idt::serial_line("[BOOT] AHCI worker begin");
    if sched::run_kernel_worker(ahci_boot_worker).is_err() {
        idt::serial_line("[BOOT] AHCI worker failed");
    }
    idt::serial_line("[BOOT] AHCI worker done");

    // virtio-gpu initialisation comes after the root filesystem is mounted:
    // its MMIO mappings and DMA buffers must not disturb the storage path.
    {
        print!("[BOOT] virtio-gpu... ");
        match virtio_gpu::init() {
            Ok(()) => {
                println!("OK");
                idt::serial_line("[BOOT] virtio-gpu ready");
                driver::driver_set_state(
                    driver::driver_register(b"virtio_gpu", driver::DeviceClass::Display),
                    driver::DriverState::Ready,
                );
            }
            Err(_) => {
                println!("not found");
                idt::serial_line("[BOOT] virtio-gpu not found");
            }
        }
    }

    // Keep IRQ delivery masked while PID 0 is still the active bootstrap
    // context.  `enter_user` installs IF in init's iret frame, so timer and
    // keyboard IRQs first arrive with a real process/kernel stack selected.
    idt::serial_line("[BOOT] IRQs deferred until init iret");

    // P6: AHCI worker 期间 BSP one-shot 可能已耗尽（中断在 IF=0 下被丢），
    // init iret（IF=1）前重新 arm，确保首个 timer 中断落在用户态并持续重臂。
    crate::apic::arm_ap_timer(crate::apic::idle_count());
    idt::serial_line("[BOOT] BSP timer re-armed");

    // Launch /System/bin/init as the first Ring-3 user process.
    // The kernel (PID 0 / idle) remains in Ring 0.
    // /System/bin/init is loaded via elf::load and jumped to via sched::enter_user.
    // All further process creation happens through fork()+exec() syscalls.
    idt::serial_line("[BOOT] checking init");
    if crate::fs_driver::FsDriver::exists(
        &crate::fs_driver::FsBackend::for_path("/System/bin/init"),
        "/System/bin/init",
    ) {
        println!("[BOOT] Launching /System/bin/init (Ring 3)...");
        idt::serial_line("[BOOT] loading init ELF");
        match elf::load("/System/bin/init") {
            Ok(loaded) => {
                // Match sys_exec: provide the System-V AT_RANDOM payload on
                // init's initial stack before any user process is entered.
                let mut random = [0u8; 16];
                if !entropy::fill(&mut random) {
                    println!("[BOOT] entropy unavailable; refusing to launch init");
                    loop {
                        unsafe { core::arch::asm!("hlt") }
                    }
                }
                let mut init_sp = loaded.stack_top - random.len() as u64;
                init_sp &= !15u64;
                let random_addr = init_sp;
                vmm::write_user(&loaded.pd, random_addr, &random);

                let kern_stack_phys = pmm::alloc_frames(process::KSTACK_FRAMES)
                    .expect("no memory for init kernel stack");
                let kern_stack_top =
                    vmm::phys_win(kern_stack_phys) as u64 + (process::KSTACK_FRAMES as u64) * 4096;

                let pid = process::spawn("init", 0).expect("spawn init");
                let slot = process::table_locked().iter().position(|p| p.pid == pid);
                if let Some(slot) = slot {
                    let mut procs = process::table_locked();
                    procs[slot].page_dir = loaded.pd;
                    procs[slot].threads[0].kernel_stack_top = kern_stack_top;
                    procs[slot].threads[0].kernel_stack_phys = kern_stack_phys;
                    procs[slot].threads[0].stack_top = loaded.stack_top;
                    procs[slot].user_stack_guard = loaded.stack_guard;
                    procs[slot].user_stack_base = loaded.stack_base;
                    procs[slot].user_stack_top = loaded.stack_top;
                }

                // The bootstrap path must use the same System-V stack ABI as
                // sys_exec. Dynamic programs enter dynlinker first, whose
                // libos startup locates envp and then the auxiliary vector.
                idt::serial_line("[BOOT] init ELF loaded");
                crate::println!(
                    "[BOOT] dynlinker_entry={:016x} init_entry={:016x} dynlinker_base={:016x} phdr={:016x}",
                    loaded.entry,
                    loaded.program_entry,
                    loaded.interp_base,
                    loaded.phdr_addr
                );
                const AT_NULL: u64 = 0;
                const AT_PHDR: u64 = 3;
                const AT_PHENT: u64 = 4;
                const AT_PHNUM: u64 = 5;
                const AT_PAGESZ: u64 = 6;
                const AT_BASE: u64 = 7;
                const AT_ENTRY: u64 = 9;
                const AT_RANDOM: u64 = 25;
                let auxv = [
                    (AT_PHDR, loaded.phdr_addr),
                    (AT_PHENT, loaded.phent),
                    (AT_PHNUM, loaded.phnum),
                    (AT_PAGESZ, 4096),
                    (AT_BASE, loaded.interp_base),
                    (AT_ENTRY, loaded.program_entry),
                    (AT_RANDOM, random_addr),
                    (AT_NULL, 0),
                ];
                for &(kind, value) in auxv.iter().rev() {
                    init_sp -= 16;
                    vmm::write_user(&loaded.pd, init_sp, &kind.to_le_bytes());
                    vmm::write_user(&loaded.pd, init_sp + 8, &value.to_le_bytes());
                }
                // envp[0] = NULL, argv[0] = NULL, argc = 0.
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &0u64.to_le_bytes());
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &0u64.to_le_bytes());
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &0u64.to_le_bytes());

                // Enter Ring 3 閳?never returns
                let boot_ticks = time::ticks_since_boot_start();
                println!(
                    "[BOOT] timing: {}ms ({} ticks @ 100Hz) from PIT init to enter_user",
                    boot_ticks * (1000 / 100),
                    boot_ticks,
                );
                sched::enter_user(loaded.entry, init_sp, kern_stack_top, &loaded.pd, pid, 0);
            }
            Err(e) => {
                println!("[BOOT] Failed to load /System/bin/init: {:?}", e);
            }
        }
    } else {
        println!("[BOOT] /System/bin/init not found 閳?halting");
    }

    loop {
    // 如 ??/bin/init 无法启动，内核停机等 ?
        unsafe { core::arch::asm!("hlt") }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe {
        core::arch::asm!("cli");
    }
    vga::WRITER
        .get()
        .set_colour(vga::Colour::LightRed, vga::Colour::Black);
    println!();
    println!("*** KERNEL PANIC ***");
    println!("{}", info);
    println!(
        "Uptime: {}ms  PID={}  TID={}",
        time::millis(),
        sched::current_pid(),
        sched::current_tid()
    );
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}
