// swapstress: 验证动态虚拟内存压缩池（sys_swapout=350 + 缺页换入）。
// 1) mmap 32MB 匿名页并逐字节写模式数据
// 2) swapout() 强制换出一轮 → 打印换出页数
// 3) 逐字节读回校验（触发缺页换入）→ PASS/FAIL
use libc;

const PAGES: usize = 8192;
const PAGE: usize = 4096;

fn main() {
    println!("[swapstress] start");
    let len = (PAGES * PAGE) as u64;
    // 2026-10-21 符号精简：原 forma_mmap(len) 便捷包装(≡ mmap 匿名 RW
    // 形态)已删，直接走 POSIX mmap(MAP_ANONYMOUS)。
    let base = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            len as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    } as i64;
    if base < 0 {
        println!("[swapstress] mmap failed: {}", base);
        return;
    }
    let p = base as usize;
    println!("[swapstress] mapped {} bytes @ {:#x}", len, base);
    // 写模式数据：页 i 的字节 j = (i + j) & 0xff
    for i in 0..PAGES {
        let off = i * PAGE;
        for j in 0..PAGE {
            unsafe {
                *((p + off + j) as *mut u8) = ((i + j) & 0xff) as u8;
            }
        }
    }
    println!("[swapstress] wrote {} pages", PAGES);
    // 强制换出多轮（验证压缩池持续回收与上限）
    let mut n: i32 = 0;
    for _ in 0..4 {
        n += unsafe { libsystem::api::swapout() };
    }
    println!("[swapstress] swapout returned {} pages", n);
    // 读回校验（SWAPPED 页触发换入）
    let mut bad = 0usize;
    for i in 0..PAGES {
        let off = i * PAGE;
        for j in 0..PAGE {
            let v = unsafe { *((p + off + j) as *const u8) };
            if v != ((i + j) & 0xff) as u8 {
                bad += 1;
            }
        }
    }
    if bad == 0 {
        println!("[swapstress] verify: PASS ({} pages, swapout={})", PAGES, n);
    } else {
        println!("[swapstress] verify: FAIL ({} bad bytes)", bad);
    }
    println!("[swapstress] done");
}
