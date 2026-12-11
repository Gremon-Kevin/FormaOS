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
#[path = "arch/iommu.rs"]
mod iommu;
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
#[path = "arch/kti.rs"]
mod kti;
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
#[path = "core/completion.rs"]
pub mod completion;
#[path = "core/aio.rs"]
pub mod aio;
#[path = "core/device_owner.rs"]
pub mod device_owner;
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
#[path = "mm/tlb.rs"]
pub mod tlb;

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
// Bundle 只读快照 + exec 门（写引擎/C3 后属于 fpmd）
#[path = "bundle/mod.rs"]
pub mod bundle;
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

fn boot_delay_ms(ms: u64) {
    let until = crate::time::now_ns().saturating_add(ms.saturating_mul(1_000_000));
    while crate::time::now_ns() < until {
        core::hint::spin_loop();
    }
}

fn recovery_write(s: &str) {
    // 同时输出到 GPU 控制台与串口：恢复控制台不能只在串口可见。
    // `console_write` 内部已做串口镜像，这里不再单独写 gdb_io。
    crate::vga::console_write(s.as_bytes());
}

/// 极简串口恢复控制台（root mount 连续失败时进入）。
/// 不依赖 rootfs / 用户态：只做重试、重启、关机、继续。相当于内置
/// initramfs 恢复路径，但不需要额外镜像和磁盘布局变更。
fn boot_recovery_console() -> bool {
    crate::debug::gdb_io::init();
    // 键盘字节改由本控制台消费（tty 不存在）。
    crate::driver::kbdout::set_recovery(true);
    recovery_write("\r\n*** FormaOS recovery: root filesystem unavailable ***\r\n");
    recovery_write("commands: retry | continue | reboot | poweroff | help\r\n");
    let mut line = [0u8; 64];
    let mut len = 0usize;
    loop {
        recovery_write("recovery> ");
        len = 0;
        loop {
            let byte = crate::debug::gdb_io::try_recv()
                .or_else(crate::driver::kbdout::recovery_input);
            let Some(b) = byte else {
                core::hint::spin_loop();
                continue;
            };
            match b {
                b'\r' | b'\n' => {
                    recovery_write("\r\n");
                    break;
                }
                0x7f | 0x08 => {
                    if len > 0 {
                        len -= 1;
                        recovery_write("\x08 \x08");
                    }
                }
                0x03 => {
                    recovery_write("^C\r\n");
                    len = 0;
                    break;
                }
                b if b >= 0x20 && b < 0x7f && len < line.len() => {
                    line[len] = b;
                    len += 1;
                    recovery_write(core::str::from_utf8(&[b]).unwrap_or(""));
                }
                _ => {}
            }
        }
        let cmd = core::str::from_utf8(&line[..len]).unwrap_or("").trim();
        match cmd {
            "retry" => match redoxfs_fs::mount() {
                Ok(()) => {
                    recovery_write("[recovery] root mounted; continuing boot\r\n");
                    crate::driver::kbdout::set_recovery(false);
                    return true;
                }
                Err(_) => recovery_write("[recovery] mount still failing\r\n"),
            },
            "continue" => {
                recovery_write("[recovery] continuing without rootfs\r\n");
                crate::driver::kbdout::set_recovery(false);
                return false;
            }
            "reboot" => crate::acpi::reboot(),
            "poweroff" => crate::acpi::power_off(),
            "help" | "" => {
                recovery_write("retry    - re-open root filesystem\r\n");
                recovery_write("continue - proceed (init will likely fail)\r\n");
                recovery_write("reboot / poweroff\r\n");
            }
            _ => recovery_write("[recovery] unknown command\r\n"),
        }
    }
}

/// 独立 initramfs 镜像（newc cpio，构建期生成）。rootfs 不可用时由内核
/// 解析 `/init` 脚本并执行内置 recovery 动作；镜像本身与 rootfs 解耦。
static INITRAMFS: &[u8] = include_bytes!("../../boot/image/initramfs.cpio");

fn initramfs_find(name: &[u8]) -> Option<&'static [u8]> {
    let mut off = 0usize;
    while off + 110 <= INITRAMFS.len() {
        if &INITRAMFS[off..off + 6] != b"070701" {
            return None;
        }
        let hex = |a: usize| -> Option<usize> {
            core::str::from_utf8(&INITRAMFS[off + a..off + a + 8])
                .ok()
                .and_then(|s| usize::from_str_radix(s, 16).ok())
        };
        let filesize = hex(54)?;
        let namesize = hex(94)?;
        let name_start = off + 110;
        let name_end = name_start.checked_add(namesize)?;
        if name_end > INITRAMFS.len() {
            return None;
        }
        let entry = &INITRAMFS[name_start..name_end];
        let entry = &entry[..entry.iter().position(|b| *b == 0).unwrap_or(entry.len())];
        let data_start = (name_end + 3) & !3;
        let data_end = data_start.checked_add(filesize)?;
        if data_end > INITRAMFS.len() {
            return None;
        }
        if entry == name {
            return Some(&INITRAMFS[data_start..data_end]);
        }
        off = (data_end + 3) & !3;
        if entry == b"TRAILER!!!" {
            return None;
        }
    }
    None
}

/// 执行 initramfs `/init` 脚本（极简行解释器：echo/recovery/retry/reboot/
/// poweroff）。返回 true 表示已接管（调用方不再继续普通启动）。
fn run_initramfs_init() -> bool {
    let Some(init) = initramfs_find(b"init") else {
        return false;
    };
    let Ok(text) = core::str::from_utf8(init) else {
        return false;
    };
    if !text.starts_with("#!forma-initramfs") {
        return false;
    }
    let mut took_over = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(msg) = line.strip_prefix("echo ") {
            recovery_write(msg);
            recovery_write("\r\n");
        } else if line == "recovery" {
            boot_recovery_console();
            took_over = true;
        } else if line == "retry" {
            if redoxfs_fs::mount().is_ok() {
                return true;
            }
        } else if line == "reboot" {
            crate::acpi::reboot();
        } else if line == "poweroff" {
            crate::acpi::power_off();
        }
    }
    took_over
}

fn mount_root_with_recovery() -> bool {
    for attempt in 0..3u64 {
        match redoxfs_fs::mount() {
            Ok(()) => {
                if attempt != 0 {
                    crate::dmesg::log(
                        crate::dmesg::LOG_INFO,
                        "[RedoxFS] mount recovered after retry",
                    );
                }
                return true;
            }
            Err(_) => {
                crate::dmesg::log(crate::dmesg::LOG_ERR, "[RedoxFS] mount failed");
                boot_delay_ms(100 * (attempt + 1));
            }
        }
    }
    crate::dmesg::log(
        crate::dmesg::LOG_ERR,
        "[RedoxFS] root mount failed 3x: entering initramfs recovery",
    );
    // 独立 initramfs 优先；缺失/解析失败再退化到内置 recovery 控制台。
    if run_initramfs_init() {
        return redoxfs_fs::mounted();
    }
    boot_recovery_console()
}

extern "C" fn ahci_boot_worker() {    #[cfg(feature = "redoxfs")]
    {
        // 引导关键 .kmod（ahci/virtio_blk）：forma-boot 从 ESP 读入、经
        // BootInfo v4 交接。装载 = ELF 段映射 + init（内部完成 devmgr 注册）。
        kmod::load_boot_modules(unsafe { &*BOOT_INFO_PTR.load(core::sync::atomic::Ordering::Acquire) });
        // AHCI 就绪后解析系统盘 GPT（mount 走 root_partition_lba）。
        if let Some(gpt) = kmod::ahci_ops().and_then(|o| o.parse_root_gpt) {
            unsafe { gpt() };
        }
        // NVMe 根盘：同样在挂载前解析命名空间 0 的 GPT（真机首选后端）。
        crate::blkcache::k_nvme_parse_gpt(0);
    }
    // 根文件系统挂载：盘上 .kmod（xhci/virtio_net）的装载点在 mount 之后。
    if mount_root_with_recovery() {
        let log = vga::boot_log_take();
        let nid = redoxfs_fs::resolve_node_id("/State/boot.log");
        if nid != 0 && !log.is_empty() {
            redoxfs_fs::write_at_by_node_id(nid, 0, log);
        }
    }
    // 根 FS 已挂载：在进入用户态前一次性加载内核 BundleRegistry（缺失/损坏则空表降级）。
    bundle::load_boot();
    // P1:根卷就绪后自动挂载数据盘到 /Volumes(spec:storage-usb §2.1)。
    crate::volumes::automount();
    // 引导模块的名称/版本从 /System 清单补全；随后按清单装载 phase 1
    // 盘上模块（xHCI、virtio-net）。模块名不再硬编码在 main.rs。
    kmod::annotate_boot_modules();
    kmod::load_manifest_modules(1);
    sched::kernel_worker_return();
}

fn kernel_main_impl(info: *const boot_info::BootInfo) -> ! {
    BOOT_INFO_PTR.store(
        info as *mut boot_info::BootInfo,
        core::sync::atomic::Ordering::Release,
    );
    vga::WRITER.get().clear();
    vga::WRITER
        .get()
        .set_colour(vga::Colour::LightGreen, vga::Colour::Black);
    println!("FormaOS booting...");
    vga::WRITER
        .get()
        .set_colour(vga::Colour::White, vga::Colour::Black);
    println!();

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

    idt::init();
    idt::init_syscall();

    // ExitBootServices does not promise that the firmware page tables remain
    // suitable for kernel use. Install the kernel-owned bootstrap mappings
    // before touching BootInfo, the allocator, or any other relocated state.
    vmm::init();
    vmm::init_pat();

    heap::init();

    time::init_pit();
    time::boot_start();
    // ── 驱动登记（统一设备表，devmgr 枚举数据源）─ ??
    driver::driver_set_state(driver::driver_register(b"time", driver::DeviceClass::Timer), driver::DriverState::Ready);
    driver::driver_set_state(driver::driver_register(b"console", driver::DeviceClass::Console), driver::DriverState::Ready);
    // 键盘设备不再内核静态登记:USB 全走用户态驱动 usbdrv(devmgr 服务),
    // 由它在枚举完成后向 devmgr 注册并心跳(devmgr 统一设备模型)。
    let _dt = time::DateTime::read();

    if info.is_null() || !unsafe { (*info).is_valid() } {
        println!("[BOOT] no usable boot info");
        loop {
            unsafe { core::arch::asm!("hlt") }
        }
    }
    // 先登记内核装载区间，再初始化 PMM：`code_ptr_valid()` 用它接受
    // "内核物理地址（-m 1G 时在 0x3c… 区间）"的 trap 帧。PMM 初始化期间
    // 就可能进中断/切换，此时若区间还是 0，合法内核帧会被判成坏帧
    // （实测 1G 启动早期 `[IRET] BAD rip=0x3c613aa0 cs=8 int=0x20`）。
    boot_info::set_kernel_image(
        unsafe { (*info).kernel_phys_start },
        unsafe { (*info).kernel_phys_end },
    );
    unsafe { pmm::init(&*info) };

    let seed = unsafe { (*info).entropy_seed };
    let strong_entropy =
        unsafe { ((*info).loader_flags & boot_info::BOOT_INFO_ENTROPY_VALID) != 0 };
    entropy::init(seed, strong_entropy);
    pmm::enable_high_memory();
    // 内核栈 arena（0005 §12.92）：必须在这里预留——此时 PMM 还没被堆/
    // 页缓存切碎（启动后最大连续段会掉到几百 KiB，512 KiB 的栈再也拿不到，
    // 表现为 `failed to spawn thread: OutOfMemory`，schedstress 的 48 线程
    // 必挂）。一次性拿一段连续区，之后所有内核栈都从这里切。
    pmm::kstack_arena_init();
    // 全部 RAM 预映射进 sparse 高端窗口(内核 CR3 下;此后运行时任何
    // 上下文的 ensure 都是纯查询,页表页不再运行时分配——曾致内核
    // memcpy 写别名页 #PF)。必须在堆扩展/任何用户上下文映射之前。
    vmm::premap_high_map();
    // 启动引导窗口结束：从这里开始记录锁序（见 lockdep::arm_order_graph）。
    crate::sync::lockdep::arm_order_graph();
    // KPTI：建共享"入口页白名单"子树并给本核填入口字段。必须在任何用户
    // 进程（enter_user）与 AP 上线之前完成。
    kti::init();
    heap::enable_expansion();
    heap::selftest();
    // IPC 表必须在任何 IPC 对象/名字登记之前重置：kbdout/uartchan/hidmouse
    // 在下面注册共享内存名字（ipc_namespace）。此前 ipc::init() 晚于驱动初始化，
    // 会把刚登记的 "shm/kbdout" 清掉，表现为 tty "kbdout lookup FAILED"。
    ipc::init();
    driver::kbdout::init();
    // 键盘共享帧：必须在 PMM 就绪（含高内存）之后分配低地址帧。
    driver::hidmouse::init();
    driver::uartchan::init();
    vga::enable_framebuffer(unsafe { &*info });

    // ACPI 表访问在表地址高于 bootstrap identity 1 GiB 时（QEMU -m 2048M：
    // RSDP/DSDT 落在内存顶附近）需要经稀疏物理映射分配页表页，必须在
    // PMM 就绪（含高内存 region）之后再解析。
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
    // VT-d：identity SLPT（0–4 GiB）启用翻译，验证现有设备 DMA。
    iommu::init();

    time::calibrate_tsc();
    // SMP: 先启 BSP 的 LAPIC，再 INIT-SIPI-SIPI 启动 parked 所有 AP 核。
    // 必须在页表就绪（vmm::init）之后、进入 /bin/init（下文 enter_user 不返回）
    // 之前。P6: 用 PIT 递减计数校准 TSC（须在 AP 启动前、单核下完成）。
    apic::init_bsp();
    ioapic::init();
    // P6-1c: IOAPIC 接 legacy 外设中断（键盘/串口直通备胎）。259 全屏蔽。
    // 必须在 IDT（向量已装）与 LAPIC（EOI 机制）就绪后调用。
    smp::start_aps();
    apic::init_bsp_timer();
    // 多核并发堆压力（BSP 侧）：AP 刚各自跑过一遍，这里再跑一遍与它们的
    // 尾部重叠，覆盖"多个核同时进货/退货"的窗口。失败即 panic。
    // 默认关（诊断设施，纯启动开销）；见 heap::BOOT_HEAP_STRESS。
    if heap::BOOT_HEAP_STRESS {
        heap::slab_stress(3000, 0);
    }
    // P6: BSP 改由本核 APIC one-shot 驱动调度（tickless）；IF 尚未打开，
    // 第一个 vector 40 会延迟到 enter_user 之后才触发。

    // No scheduler state or user trap frame exists yet. Keep IRQ0 masked
    // while mounting the root filesystem.
    unsafe {
        core::arch::asm!("cli");
    }
    // IPC 初始化已在驱动注册之前完成（见上）。
    crate::vfs::mount::init();
    service_fs::init();
    process::init();
    // 页表页审计：所有可达表页的 refcount 必须恰好为 1。某个表页被提前
    // 释放后又被当数据/栈用时，它仍挂在页表里——之后任何建映射的 PTE 写
    // 都会落到那块内存上（能同时解释栈被写坏与堆块被莫名写入）。
    // 审计结果走 flight 环（规约通道），不再 serial 打印刷屏。
    {
        let (tables, bad) = vmm::audit_table_refs();
        crate::flight::trace(44, ((bad as u64) << 32) | (tables as u64));
    }

    // Boot storage work runs on a real kernel-only context and stack.  It
    // cannot return through the user iret path; the trampoline switches back
    // to this bootstrap context after mounting the root filesystem.
    if sched::run_kernel_worker(ahci_boot_worker).is_err() {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "[BOOT] AHCI worker failed");
    }

    // virtio-gpu 装载与初始化在根文件系统挂载之后：.kmod 从盘上读入，
    // 其 MMIO 映射与 DMA 缓冲不得打扰存储路径。清单 phase 2。
    kmod::load_manifest_modules(2);

    // Keep IRQ delivery masked while PID 0 is still the active bootstrap
    // context.  `enter_user` installs IF in init's iret frame, so timer and
    // keyboard IRQs first arrive with a real process/kernel stack selected.

    // P6: AHCI worker 期间 BSP one-shot 可能已耗尽（中断在 IF=0 下被丢），
    // init iret（IF=1）前重新 arm，确保首个 timer 中断落在用户态并持续重臂。
    crate::apic::arm_ap_timer(crate::apic::idle_count());

    // Launch /Apps/system/init/init as the first Ring-3 user process.
    // The kernel (PID 0 / idle) remains in Ring 0.
    // /Apps/system/init/init is loaded via elf::load and jumped to via sched::enter_user.
    // All further process creation happens through fork()+exec() syscalls.
    // second-boot-corruption 取证：捕获 exists() 遍历树时的读（root 节点等）。
    crate::redoxfs_fs::TRACE_MOUNT.store(1, core::sync::atomic::Ordering::Relaxed);
    let init_exists = crate::fs_driver::FsBackend::for_path("/Apps/system/init/init").exists("/Apps/system/init/init");
    crate::redoxfs_fs::TRACE_MOUNT.store(0, core::sync::atomic::Ordering::Relaxed);
    if init_exists {
        match elf::load("/Apps/system/init/init") {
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

                let kern_stack_phys = pmm::kstack_alloc()
                    .expect("no memory for init kernel stack");
                // **必须打标**（0005 §12.49，野跳根因）：
                // fork/clone/sys_proc/smp 的内核栈都走 `kstack_mark`，**只有
                // init 的引导栈漏了**。没打标 → `kstack_frame_marked_in()`
                // 恒为 false → PMM 把这块 1 MiB 当空闲再发出去；现场正是
                // 一个 3 MiB 的堆 extent（0x5281010 起）盖住了 init 的栈
                // （0x52a5000..0x53a5000），栈顶 trap 帧被数据填满 →
                // `ret`/`iretq` 跳到野地址（RIP=0x8001/0x2_3c532ab5）。
                // TCG 写断点（Z2）抓到的写入者就是这次 memcpy：
                //   rdi=0xffff800005281010 rdx=0x300000（3 MiB）
                pmm::kstack_mark(kern_stack_phys, process::KSTACK_FRAMES);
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
                    // 引导路径不经过 sys_exec，必须自己建立栈映射/VMA：
                    // 现在普通 exec 的 8 MiB 栈是按需映射的，而 bootstrap
                    // 用 write_user 直接写 init 栈（不会触发缺页分配），
                    // 所以这里为 init 预映射整段栈并登记 VMA，保证后续
                    // 缺页/COW 仍能识别该区间。
                    if loaded.stack_guard != 0 && loaded.stack_base < loaded.stack_top {
                        let pre = 128usize.min(loaded.stack_pages);
                        let pre_base = loaded
                            .stack_top
                            .saturating_sub(pre as u64 * pmm::PAGE_SIZE as u64);
                        if vmm::map_user_pages(&loaded.pd, pre_base, pre) {
                            vmm::vma_insert(
                                &mut procs[slot].vmas,
                                vmm::Vma {
                                    base: loaded.stack_guard + 0x1000,
                                    end: loaded.stack_top,
                                    prot: vmm::VMA_READ | vmm::VMA_WRITE,
                                    kind: vmm::VmaKind::Stack,
                                    shared: false,
                                    shm: 0,
                                    file: vmm::NO_FILE,
                                },
                            );
                        }
                    }
                }

                // The bootstrap path must use the same System-V stack ABI as
                // sys_exec. Dynamic programs enter dynlinker first, whose
                // libos startup locates envp and then the auxiliary vector.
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
                let execfn = b"/Apps/system/init/init\0";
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

                // 进入用户态前关闭 `[EV]` 的同步串口打印：事件仍写入环形
                // 缓冲（崩溃时 dump_tail 可取证），但运行期不再逐条占用串口/
                // 中断上下文。4 核一次启动实测 [EV] 占串口输出 ~2/3（966 行），
                // 是登录后卡顿与串口交错的主要来源之一。启动早期保留打印。
                crate::diag::set_enabled(false);

                // Enter Ring 3 — never returns.
                // 启动耗时归因走 TSC 单调域（PIT tick 在 IF=0 期恒为 0，不可用），
                // 不在此打印；需要时从 boot.log / kstat 读取。
                sched::enter_user(loaded.entry, init_sp, kern_stack_top, &loaded.pd, pid, 0);
            }
            Err(e) => {
                println!("[BOOT] Failed to load /Apps/system/init/init: {:?}", e);
            }
        }
    } else {
        println!("[BOOT] /Apps/system/init/init not found — halting");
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
    // 先停其它核，再打印：其它核继续跑会改写 panic 现场，甚至在打印期间
    // 再次触发异常。NMI 广播失败（早期 panic）时退化为只停当前核。
    apic::panic_stop_others();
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
