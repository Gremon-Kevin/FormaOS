#![feature(restricted_std)]

//! udrvprobe — 验证用户态 PCI/IOMMU/DMA/MMIO 原语。
//! 目标设备：QEMU virtio-rng-pci（vendor 0x1af4, device 0x1005）。

use abi::udrv::PciInfo;

fn main() {
    let mut raw = [0u8; core::mem::size_of::<PciInfo>()];
    let r = unsafe { libsystem::api::udrv_pci_info(0x1af4, 0x1005, 0, raw.as_mut_ptr()) };
    if r < 0 {
        println!("udrvprobe: FAIL no virtio-rng (r={})", r);
        return;
    }
    let info = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const PciInfo) };
    println!(
        "udrvprobe: bdf=0x{:x} bar0=0x{:x} bar4=0x{:x}",
        info.bdf, info.bar[0], info.bar[4]
    );

    // 设备所有权（macOS 风格）：测试进程自己充当匹配者写策略，再 claim。
    let drv = b"udrvprobe\0";
    let g = unsafe {
        libsystem::api::udrv_device_grant(info.bdf as u32, drv.as_ptr() as *const libc::c_char)
    };
    let c = unsafe { libsystem::api::udrv_device_claim(info.bdf as u32) };
    if g < 0 || c < 0 {
        println!("udrvprobe: FAIL claim g={} c={}", g, c);
        return;
    }

    let d = unsafe { libsystem::api::udrv_domain_create(info.bdf as u32) };
    if d < 0 {
        println!("udrvprobe: FAIL domain_create ({})", d);
        return;
    }

    let mut va = 0u64;
    let mut iova = 0u64;
    let r = unsafe { libsystem::api::udrv_dma_alloc(1, info.bdf as u32, &mut va, &mut iova) };
    if r < 0 {
        println!("udrvprobe: FAIL dma_alloc ({})", r);
        return;
    }
    unsafe {
        core::ptr::write_volatile(va as *mut u64, 0x5A5A_1234_DEAD_BEEF);
    }
    let v = unsafe { core::ptr::read_volatile(va as *const u64) };
    if v != 0x5A5A_1234_DEAD_BEEF {
        println!("udrvprobe: FAIL dma readback 0x{:x}", v);
        return;
    }

    // DMA 生命周期：sync（x86 空操作）→ free → 二次 free 必须 EINVAL。
    let sync = unsafe { libsystem::api::udrv_dma_sync(va, 1) };
    let freed = unsafe { libsystem::api::udrv_dma_free(va, 1) };
    let again = unsafe { libsystem::api::udrv_dma_free(va, 1) };
    if sync != 0 || freed != 0 || again != -22 {
        println!(
            "udrvprobe: FAIL dma lifecycle sync={} free={} again={}",
            sync, freed, again
        );
        return;
    }
    println!("udrvprobe: dma lifecycle ok (sync/free/double-free)");

    let mut mmio = -1i64;
    for i in 0..6 {
        if info.bar[i] != 0 && info.bar_len[i] > 0 {
            let m = unsafe { libsystem::api::udrv_mmio_map(info.bdf as u32, i as u32, 4096) };
            if m >= 0 {
                mmio = m;
                break;
            }
        }
    }
    if mmio < 0 {
        println!("udrvprobe: FAIL mmio map");
        return;
    }
    let magic = unsafe { core::ptr::read_volatile(mmio as *const u32) };

    // ---- 域生命周期：单 owner + 进程退出 fail-closed 释放 ----
    // 用无设备的假 BDF（bus 255 / devfn 0x10），不会产生真实 DMA。
    let fake = 0xFF10u32;
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // 子进程：先写策略再 claim（root 测试进程自己充当匹配者）。
        let g = unsafe {
            libsystem::api::udrv_device_grant(fake, drv.as_ptr() as *const libc::c_char)
        };
        let c = unsafe { libsystem::api::udrv_device_claim(fake) };
        let r = if g == 0 && c == 0 {
            unsafe { libsystem::api::udrv_domain_create(fake) }
        } else {
            -1
        };
        if r < 0 {
            println!("udrvprobe: FAIL child claim/domain g={} c={} r={}", g, c, r);
            unsafe { libc::_exit(1) };
        }
        println!("udrvprobe: child claim ok");
        let ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 300_000_000,
        };
        unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
        unsafe { libc::_exit(0) };
    }
    if pid < 0 {
        println!("udrvprobe: FAIL fork");
        return;
    }
    // 子进程活着时，别人再 claim 同一 BDF 必须是 EBUSY(-16)。
    let ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
    let busy = unsafe { libsystem::api::udrv_device_claim(fake) };
    if busy != -16 {
        println!("udrvprobe: FAIL owner not enforced (r={})", busy);
        return;
    }
    // 有界等待：子进程若因调度问题一直没跑，别把用例挂死（快速失败）。
    let mut st = 0i32;
    let mut reaped = false;
    for _ in 0..400 {
        let w = unsafe { libc::waitpid(pid, &mut st, 1 /* WNOHANG */) };
        if w == pid {
            reaped = true;
            break;
        }
        let ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 5_000_000,
        };
        unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
    }
    if !reaped {
        println!("udrvprobe: FAIL child never ran (scheduler?)");
        return;
    }
    // 子进程退出后 owner 必须已撤销（fail-closed），可以重新 claim。
    let after = unsafe { libsystem::api::udrv_device_claim(fake) };
    if after < 0 {
        println!("udrvprobe: FAIL device not released on exit ({})", after);
        return;
    }
    let d2 = unsafe { libsystem::api::udrv_domain_create(fake) };
    if d2 < 0 {
        println!("udrvprobe: FAIL re-domain ({})", d2);
        return;
    }
    let mut va2 = 0u64;
    let mut iova2 = 0u64;
    let r = unsafe { libsystem::api::udrv_dma_alloc(1, fake, &mut va2, &mut iova2) };
    if r < 0 {
        println!("udrvprobe: FAIL realloc dma ({})", r);
        return;
    }
    println!("udrvprobe: lifecycle ok (EADDRINUSE while alive, released on exit)");

    // ---- 非 root 能力门（能力优先，不再靠 uid==0）----
    let npid = unsafe { libc::fork() };
    if npid == 0 {
        // 丢掉 root：之后只能靠 devmgr 的策略 + claim 拿资源。
        unsafe {
            libc::setgid(1000);
            libc::setuid(1000);
        }
        let mut raw2 = [0u8; core::mem::size_of::<PciInfo>()];
        let info_ok = unsafe {
            libsystem::api::udrv_pci_info(0x1af4, 0x1005, 0, raw2.as_mut_ptr())
        } >= 0;
        // 未授权 BDF：写策略/认领/建域全部 EPERM。
        let ungranted = 0xFF20u32;
        let g = unsafe {
            libsystem::api::udrv_device_grant(ungranted, drv.as_ptr() as *const libc::c_char)
        };
        let c = unsafe { libsystem::api::udrv_device_claim(ungranted) };
        let d = unsafe { libsystem::api::udrv_domain_create(ungranted) };
        // 能力命名空间不是设备：硬件原语必须 EINVAL。
        let hid = unsafe {
            libsystem::api::udrv_domain_create(abi::udrv::AUTHORITY_HID as u32)
        };
        // 未认领但身份已授权（devmgr 已写策略）的服务仍可打日志：
        // 否则"授权/认领失败"本身无法上报。
        let dbg = unsafe { libsystem::api::udrv_dbg_print(b"x".as_ptr(), 1) };
        let net = unsafe { libsystem::api::net_res_deliver(core::ptr::null(), 0) };
        if !info_ok || g != -1 || c != -1 || d != -1 || hid != -22 || dbg != 0 || net != -1 {
            println!(
                "udrvprobe: FAIL non-root gate info={} grant={} claim={} domain={} hid={} dbg={} net={}",
                info_ok, g, c, d, hid, dbg, net
            );
            unsafe { libc::_exit(1) };
        }
        println!("udrvprobe: non-root capability gate ok");
        unsafe { libc::_exit(0) };
    }
    if npid < 0 {
        println!("udrvprobe: FAIL non-root fork");
        return;
    }
    let mut nst = 0i32;
    let mut nreaped = false;
    for _ in 0..400 {
        let w = unsafe { libc::waitpid(npid, &mut nst, 1 /* WNOHANG */) };
        if w == npid {
            nreaped = true;
            break;
        }
        let ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 5_000_000,
        };
        unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
    }
    if !nreaped || nst != 0 {
        println!("udrvprobe: FAIL non-root gate child status={}", nst);
        return;
    }

    println!(
        "udrvprobe: PASS bdf=0x{:x} iova=0x{:x} mmio=0x{:x} magic=0x{:x}",
        info.bdf, iova, mmio, magic
    );
}
