// src/main.rs：内核入口（x86_64 长模式、no_std）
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
    // VGA 直写 'K' 证明 _start 已执行（第 5 格）；恒等映射下 0xB8000 可直接写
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

// ============================ Kernel Core
// =======================================
//  arch/
//   io          低 ??I/O 端口（inb/outb??//   vga         VGA 文本模式驱 ??+ print!/println! ??//   gdt         全局描述符表（GDT / TSS??//   percpu      per-CPU 状态（GS-base，内核栈指针 ?//   idt         中 ??异常描述符表、trap_common、syscall/sysret
//   acpi        ACPI 解析（RSDP→RSDT→FADT/MADT??//   apic        本 ??APIC（BSP 软启用，INIT-SIPI-SIPI??//   smp         对称多处理：AP ??trampoline 启 ??& park
//  memory/
//   mem         物理与虚拟内存管理器
//   heap        内核堆分配器（bump + freelist??//   pmm         物理内存帧分配 ??
//   vmm         虚拟内存管理 ? 级页表、用??内核地址空 ??
//  scheduler/
//   sched       调度器：抢占轮转、enter_user（iretq）、yield
//  sync/
//   spinlock    自旋锁（关中 ?+ 未 ??CAS??//   mutex       睡眠互斥锁（可阻塞 ??
#[path = "arch/acpi.rs"]
// ----------------------------------------------------------------
mod acpi;
#[path = "arch/apic.rs"]
mod apic;
#[path = "boot/boot_info.rs"]
mod boot_info;
#[path = "security/entropy.rs"]
mod entropy;
#[path = "arch/gdt.rs"]
mod gdt;
#[path = "arch/ioapic.rs"]
mod ioapic;
#[path = "mm/heap.rs"]
mod heap;
#[path = "arch/idt.rs"]
mod idt;
#[path = "arch/io.rs"]
mod io;
#[path = "mm/mem.rs"]
mod mem;
#[path = "arch/percpu.rs"]
mod percpu;
#[path = "core/prof.rs"]
mod prof;
#[path = "mm/pmm.rs"]
mod pmm;
#[path = "arch/smp.rs"]
mod smp;
#[path = "arch/fpu.rs"]
mod fpu;
#[path = "arch/dbgwatch.rs"]
mod dbgwatch;
#[path = "core/blkcache.rs"]
mod blkcache;
#[path = "core/flight.rs"]
mod flight;
#[path = "core/dmesg.rs"]
mod dmesg;
#[path = "core/err.rs"]
mod err;
#[path = "core/diag.rs"]
pub mod diag;
#[path = "core/irqsave.rs"]
mod irqsave;
#[path = "core/klog.rs"]
mod klog;
#[path = "core/oom.rs"]
mod oom;
#[path = "sync/mod.rs"]
mod sync;
#[path = "core/timer.rs"]
mod timer;
#[path = "graphics/vga.rs"]
mod vga;
#[path = "mm/vmm.rs"]
mod vmm;

// ----------------------------------------------------------------
// ----------------------------------------------------------------
//  process/
//   process     进程表：spawn/fork/reap/signal/exec 状态机
//   elf         ELF64 加载器：段映 ???LoadedElf
//  vfs/
//   inode       VFS inode 抽象（InodeKind + Inode 描述符）
//   filesystem  FileSystem trait（所 ?FS 实现的统一接口 ?//   mount       挂载点表（路径前 ????后端路由??//   redoxfs     RedoxFS persistent filesystem adapter
//   procfs      合成只读文件系统 /State/proc（兼容别 ?/proc??//   fs_driver   FsBackend 多路复用器 + ServiceFs（/dev、/sys）?//   vfs         POSIX VFS 层：fd 表、路径解析、open/read/write/??//  ipc/
//   pipe        匿名管道（环形缓冲 ??+ 阻 ??read/write??//  security/    （预留：credentials / capabilities??//  syscall/
#[path = "process/elf.rs"]
//   syscall     系统调用分派（int 0x80 / syscall/sysret??// ══════════════════════════════════════════════════════════════════════════ ?
mod elf;
#[path = "vfs/filesystem.rs"]
mod filesystem;
#[path = "vfs/fs_driver.rs"]
mod fs_driver;
#[path = "vfs/service_fs.rs"]
mod service_fs;
#[path = "vfs/inode.rs"]
mod inode;
#[path = "ipc/namespace.rs"]
pub mod ipc_namespace;
#[path = "ipc/pty.rs"]
pub mod pty;
#[path = "ipc/timerfd.rs"]
pub mod timerfd;
#[path = "ipc/port.rs"]
pub mod ipc_port;
#[path = "ipc/fifo.rs"]
pub mod ipc_fifo;
#[path = "ipc/shm.rs"]
pub mod ipc_shm;
#[path = "ipc/signal.rs"]
pub mod ipc_signal;
/// POSIX 消息队列（mq_open/mq_send/mq_receive/mq_notify）。
#[path = "ipc/mq.rs"]
pub mod ipc_mq;

// IPC sub-namespace lives in ipc/mod.rs. The direct compatibility
// modules above stay public because existing syscall code uses those paths.
#[path = "ipc/mod.rs"]
pub mod ipc;
#[path = "process/process.rs"]
mod process;
#[path = "fs/procfs.rs"]
mod procfs;
#[path = "fs/redoxfs_disk.rs"]
mod redoxfs_disk;
#[path = "fs/fat32_fs.rs"]
mod fat32_fs;
#[path = "fs/exfat_fs.rs"]
mod exfat_fs;
#[path = "fs/datafs.rs"]
mod datafs;
#[path = "fs/redoxfs_fs.rs"]
mod redoxfs_fs;
#[path = "sched/sched.rs"]
mod sched;
#[path = "security.rs"]
mod security;
#[path = "audit.rs"]
mod audit;
#[path = "syscall/syscall.rs"]
mod syscall;
#[path = "vfs/volumes.rs"]
pub mod volumes;
#[path = "vfs/vfs.rs"]
mod vfs;
#[path = "socket/mod.rs"]
mod socket;

// ----------------------------------------------------------------
// ----------------------------------------------------------------
//  driver/
//   keyboard    Set-1 扫描码解码（USB 键盘经 kbdout::feed 复用;PS/2 已删除）
//   time        PIT 计时器（100 Hz tick?? CMOS RTC 读 ??
//  graphics/
//   kmod        内核态可装载驱动（.kmod）装载器；5 族硬件驱动已全部
//               迁出到 drivers/kernel/（ahci/virtio_blk/xhci/virtio_gpu/virtio_net），
//               内核只保留 devmgr 设备表 + 输入环基础设施（kbdout/hidmouse/uartchan）。
#[path = "platform/keyboard.rs"]
mod keyboard;
#[path = "platform/time.rs"]
mod time;
#[path = "platform/mod.rs"]
mod driver;
#[path = "core/kmod.rs"]
mod kmod;
#[path = "debug/mod.rs"]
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


/// BootInfo 指针交接：kernel worker（挂盘路径）需要读 v4 的 kmod 区，
/// 而 worker 是无参 extern "C"。装载在 early init 完成后发生，BootInfo
/// 的内存（loader 所有）此刻仍然有效（UEFI loader 生命周期覆盖整个 boot）。
static BOOT_INFO_PTR: core::sync::atomic::AtomicPtr<boot_info::BootInfo> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

extern "C" fn ahci_boot_worker() {    #[cfg(feature = "redoxfs")]
    {
        // 引导关键 .kmod（ahci/virtio_blk）：forma-boot 从 ESP 读入、经
        // BootInfo v4 交接。装载 = ELF 段映射 + init（内部完成 devmgr 注册）。
        print!("[WORKER] loading boot kmods... ");
        kmod::load_boot_modules(unsafe { &*BOOT_INFO_PTR.load(core::sync::atomic::Ordering::Acquire) });
        // AHCI 就绪后解析系统盘 GPT（mount 走 root_partition_lba）。
        if let Some(gpt) = kmod::ahci_ops().and_then(|o| o.parse_root_gpt) {
            unsafe { gpt() };
        }
        // NVMe 根盘：同样在挂载前解析命名空间 0 的 GPT（真机首选后端）。
        crate::blkcache::k_nvme_parse_gpt(0);
        println!("done");
    }
    // 根文件系统挂载：盘上 .kmod（xhci/virtio_net）的装载点在 mount 之后。
    match redoxfs_fs::mount() {
        Ok(()) => {
            // println! 同时落 VGA 与串口(串口日志有大量 println-only 行为证),
            // 此前的显式 serial_line 是逐字节重复的第二遍——已删。
            println!("[RedoxFS] Mounted OK");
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
    // P1:根卷就绪后自动挂载数据盘到 /Volumes(spec:storage-usb §2.1)。
    crate::volumes::automount();
    // P4:xHCI 主机控制器(硬件层 .kmod 从 /System/drivers/kernel/ 装载;
    // HID/MSC 类驱动在用户态 usbdrv 服务,经 DEV_LIST/HID_READ/MSC_XFER
    // 消费 kmod 的传输原语)。
    print!("[WORKER] loading xhci kmod... ");
    if kmod::load_disk_module(abi::kmod::KMOD_XHCI, "/System/drivers/kernel/xhci.kmod") {
        println!("OK");
    } else {
        println!("failed");
    }
    // virtio-net（盘上 .kmod；无设备时 absent，不阻塞启动）。devmgr 注册
    // （net0/Network）在 kmod init 内部完成。
    print!("[WORKER] virtio-net... ");
    if kmod::load_disk_module(abi::kmod::KMOD_VIRTIO_NET, "/System/drivers/kernel/virtio_net.kmod") {
        println!("OK");
    } else {
        println!("absent");
    }
    sched::kernel_worker_return();
}

fn kernel_main_impl(info: *const boot_info::BootInfo) -> ! {
    BOOT_INFO_PTR.store(
        info as *mut boot_info::BootInfo,
        core::sync::atomic::Ordering::Release,
    );
    // 最早的诊断输出：直达VGA，证明 kernel_main 已被调用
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
    // XSAVE/XCR0:启用 AVX/AVX-512 状态保存(每核 per-CPU;AP 在 ap_main
    // 调用同一函数)。必须发生在首个用户线程调度前,否则用户态 AVX 指令 #UD。
    fpu::init_fpu_xsave();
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
    // ── 驱动登记（统一设备表，devmgr 枚举数据源）─ ??
    driver::driver_set_state(driver::driver_register(b"time", driver::DeviceClass::Timer), driver::DriverState::Ready);
    driver::driver_set_state(driver::driver_register(b"console", driver::DeviceClass::Console), driver::DriverState::Ready);
    // 键盘设备不再内核静态登记:USB 全走用户态驱动 usbdrv(devmgr 服务),
    // 由它在枚举完成后向 devmgr 注册并心跳(devmgr 统一设备模型)。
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
    boot_info::set_kernel_image(
        unsafe { (*info).kernel_phys_start },
        unsafe { (*info).kernel_phys_end },
    );
    idt::serial_line("[BOOT] PMM initialized");

    let seed = unsafe { (*info).entropy_seed };
    let strong_entropy =
        unsafe { ((*info).loader_flags & boot_info::BOOT_INFO_ENTROPY_VALID) != 0 };
    entropy::init(seed, strong_entropy);
    idt::serial_line("[BOOT] entropy initialized");
    pmm::enable_high_memory();
    // 全部 RAM 预映射进 sparse 高端窗口(内核 CR3 下;此后运行时任何
    // 上下文的 ensure 都是纯查询,页表页不再运行时分配——曾致内核
    // memcpy 写别名页 #PF)。必须在堆扩展/任何用户上下文映射之前。
    vmm::premap_high_map();
    idt::serial_line("[BOOT] high map premapped");
    heap::enable_expansion();
    heap::selftest();
    // 飞行环物理地址:内核是 PIE,符号值是镜像内偏移,物理落点每次
    // 装载不同——打到这里供宿主测试直接 pmemsave 定位。
    idt::serial_hex_line("[FLIGHT] ring phys=", crate::flight::ring_phys());
    driver::kbdout::init();
    // 键盘共享帧：必须 ?PMM 就绪（含高内存）之后分配低地址帧 ?
    driver::hidmouse::init();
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
    // 多核并发堆压力（BSP 侧）：AP 刚各自跑过一遍，这里再跑一遍与它们的
    // 尾部重叠，覆盖"多个核同时进货/退货"的窗口。失败即 panic。
    heap::slab_stress(3000, 0);
    // P6: BSP 改由本 ??APIC one-shot 驱动调度（tickless）；IF 尚未打开??    // 第一 ?vector 40 会延迟到 enter_user 之后才触发 ?

    // No scheduler state or user trap frame exists yet. Keep IRQ0 masked
    // while mounting the root filesystem.
    unsafe {
        core::arch::asm!("cli");
    }
    ipc::init();
    service_fs::init();
    idt::serial_line("[BOOT] process init begin");
    process::init();
    idt::serial_line("[BOOT] process init done");
    // 页表页审计：所有可达表页的 refcount 必须恰好为 1。某个表页被提前
    // 释放后又被当数据/栈用时，它仍挂在页表里——之后任何建映射的 PTE 写
    // 都会落到那块内存上（能同时解释栈被写坏与堆块被莫名写入）。
    {
        let (tables, bad) = vmm::audit_table_refs();
        idt::serial_hex_line("[PTAUDIT] tables=", tables);
        idt::serial_hex_line("[PTAUDIT] bad=", bad);
    }

    // Boot storage work runs on a real kernel-only context and stack.  It
    // cannot return through the user iret path; the trampoline switches back
    // to this bootstrap context after mounting the root filesystem.
    idt::serial_line("[BOOT] AHCI worker begin");
    if sched::run_kernel_worker(ahci_boot_worker).is_err() {
        idt::serial_line("[BOOT] AHCI worker failed");
    }
    idt::serial_line("[BOOT] AHCI worker done");

    // virtio-gpu 装载与初始化在根文件系统挂载之后：.kmod 从盘上读入，
    // 其 MMIO 映射与 DMA 缓冲不得打扰存储路径。
    {
        print!("[BOOT] virtio-gpu... ");
        if kmod::load_disk_module(abi::kmod::KMOD_VIRTIO_GPU, "/System/drivers/kernel/virtio_gpu.kmod") {
            println!("OK");
            idt::serial_line("[BOOT] virtio-gpu ready");
        } else {
            println!("not found");
            idt::serial_line("[BOOT] virtio-gpu not found");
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
    if crate::fs_driver::FsBackend::for_path("/System/bin/init").exists("/System/bin/init") {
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

                let kern_stack_phys = pmm::alloc_kind(pmm::FrameKind::Contig(process::KSTACK_FRAMES))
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
                const AT_NULL: u64 = 0;
                const AT_PHDR: u64 = 3;
                const AT_PHENT: u64 = 4;
                const AT_PHNUM: u64 = 5;
                const AT_PAGESZ: u64 = 6;
                const AT_BASE: u64 = 7;
                const AT_ENTRY: u64 = 9;
                const AT_RANDOM: u64 = 25;
                const AT_EXECFN: u64 = 31;
                // execfn：与 sys_exec 的 AT_EXECFN 对齐（System-V 标准条目）。
                let execfn = b"/System/bin/init\0";
                init_sp -= execfn.len() as u64;
                init_sp &= !7u64;
                let execfn_addr = init_sp;
                vmm::write_user(&loaded.pd, init_sp, execfn);
                let auxv = [
                    (AT_PHDR, loaded.phdr_addr),
                    (AT_PHENT, loaded.phent),
                    (AT_PHNUM, loaded.phnum),
                    (AT_PAGESZ, 4096),
                    (AT_BASE, loaded.interp_base),
                    (AT_ENTRY, loaded.program_entry),
                    (AT_RANDOM, random_addr),
                    (AT_EXECFN, execfn_addr),
                    (AT_NULL, 0),
                ];
                for &(kind, value) in auxv.iter().rev() {
                    init_sp -= 16;
                    vmm::write_user(&loaded.pd, init_sp, &kind.to_le_bytes());
                    vmm::write_user(&loaded.pd, init_sp + 8, &value.to_le_bytes());
                }
                // envp[0] = NULL, argv[1] = NULL, argv[0] = &execfn[0], argc = 1.
                let argv0 = execfn_addr;
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &0u64.to_le_bytes());
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &0u64.to_le_bytes());
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &argv0.to_le_bytes());
                init_sp -= 8;
                vmm::write_user(&loaded.pd, init_sp, &1u64.to_le_bytes());

                // Enter Ring 3 — never returns
                // PIT tick 靠 IRQ0 累加,而本函数之前整个内核期 IF=0
                // ("IRQs deferred until init iret")——tick 恒为 0,曾打出
                // "80ms from PIT init to enter_user" 假基线(init 侧
                // CLOCK_MONOTONIC 实测 ~12s)。改用 TSC 单调域。
                let boot_ms = time::ns_since_boot_start() / 1_000_000;
                println!(
                    "[BOOT] timing: {}ms (TSC monotonic) from boot start to enter_user",
                    boot_ms,
                );
                sched::enter_user(loaded.entry, init_sp, kern_stack_top, &loaded.pd, pid, 0);
            }
            Err(e) => {
                println!("[BOOT] Failed to load /System/bin/init: {:?}", e);
            }
        }
    } else {
        println!("[BOOT] /System/bin/init not found — halting");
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
