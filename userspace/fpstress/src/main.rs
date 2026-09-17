#![feature(restricted_std)]


// ===== fpstress：libdsm 帧池 + 多页共享 attach 验证（P1 + M1 FramePool） =====
//
// 行为：
//   1. 经 SYS_DSM_SHM_CREATE(358) 创建 "fpdemo" 共享对象（2 页）并 attach
//   2. 初始化帧池：4 槽 × 512B（布局 §2.3）
//   3. 生产者 produce 4 帧（帧 i 填充 0x30+i），第 5 次应失败（满）
//   4. 消费者 consume 校验每帧内容（ready_mask 提交/归还）
//   5. 归还后再次 produce 应成功（槽复用）→ 打印 PASS
//
// 证明：驱动 → 业务共享内存数据面的帧池形态（零拷贝 + ready_mask 门铃），
//       以及内核多页共享对象 attach（anon_shm_pages 多页映射）。
use libc;
use libdsm::FramePoolHeader;

fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn dsm_shm_create(name: &[u8], pages: u64) -> i64 {
    syscall2(358, name.as_ptr() as u64, pages)
}
fn dsm_shm_attach(shm: u64) -> i64 {
    syscall1(359, shm)
}
fn exit(code: i64) -> ! {
    unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); }
}

fn put_str(s: &str) {
    let _ = unsafe { libc::write(1 as i32, s.as_bytes().as_ptr() as *const libc::c_void, s.as_bytes().len() as usize) };
}
fn put_u64(v: u64) {
    if v == 0 {
        put_str("0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut n = v;
    let mut i = 19;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i -= 1;
    }
    let _ = unsafe { libc::write(1 as i32, (&buf[i + 1..]).as_ptr() as *const libc::c_void, (&buf[i + 1..]).len() as usize) };
}

const FRAMES: u32 = 4;
const FRAME_SIZE: u32 = 512;

fn main() {
    put_str("[fpstress] start\n");
    let shm = dsm_shm_create(b"fpdemo\0", 2);
    if shm <= 0 {
        put_str("[fpstress] create failed err=");
        put_u64((-shm) as u64);
        put_str("\n");
        exit(1);
    }
    let va = dsm_shm_attach(shm as u64);
    if va <= 0 {
        put_str("[fpstress] attach failed err=");
        put_u64((-va) as u64);
        put_str("\n");
        exit(1);
    }
    let pool = unsafe { &mut *(va as *mut FramePoolHeader) };
    if !pool.init(FRAMES, FRAME_SIZE, 0) {
        put_str("[fpstress] init failed\n");
        exit(1);
    }

    // 1) 生产者提交 4 帧
    let mut ok = true;
    for i in 0..FRAMES {
        let mut data = [0u8; FRAME_SIZE as usize];
        for b in data.iter_mut() {
            *b = 0x30 + (i as u8);
        }
        if !pool.produce(data.as_ptr(), data.len()) {
            put_str("[fpstress] submit #");
            put_u64(i as u64);
            put_str(" failed (unexpected)\n");
            ok = false;
        }
    }
    // 满池：第 5 次应失败
    let data = [0x7Fu8; 64];
    if pool.produce(data.as_ptr(), data.len()) {
        put_str("[fpstress] submit when full should fail\n");
        ok = false;
    }

    // 2) 消费者 consume + 校验
    let mut seen = [false; FRAMES as usize];
    for _ in 0..FRAMES {
        let mut buf = [0u8; FRAME_SIZE as usize];
        if pool.consume(buf.as_mut_ptr(), buf.len()) {
            let idx = buf[0] - 0x30;
            if idx >= FRAMES as u8 {
                put_str("[fpstress] bad frame idx\n");
                ok = false;
                continue;
            }
            let mut bad = false;
            for &b in &buf[1..] {
                if b != buf[0] {
                    bad = true;
                    break;
                }
            }
            if bad {
                put_str("[fpstress] frame ");
                put_u64(idx as u64);
                put_str(" content mismatch\n");
                ok = false;
            }
            seen[idx as usize] = true;
        } else {
            put_str("[fpstress] consume returned none (unexpected)\n");
            ok = false;
            break;
        }
    }
    for i in 0..FRAMES as usize {
        if !seen[i] {
            put_str("[fpstress] frame ");
            put_u64(i as u64);
            put_str(" never consumed\n");
            ok = false;
        }
    }

    // 3) 归还后槽位复用：再 produce 应成功
    let mut data = [0x5Au8; 128];
    data[0] = 0xAA;
    if !pool.produce(data.as_ptr(), data.len()) {
        put_str("[fpstress] resubmit after release failed\n");
        ok = false;
    }
    let mut buf = [0u8; 128];
    if pool.consume(buf.as_mut_ptr(), buf.len()) {
        if buf[0] != 0xAA {
            put_str("[fpstress] reused frame content mismatch\n");
            ok = false;
        }
    } else {
        put_str("[fpstress] resubmit consume failed\n");
        ok = false;
    }

    if ok {
        put_str("[fpstress] PASS\n");
    } else {
        put_str("[fpstress] FAIL\n");
    }
    exit(if ok { 0 } else { 1 });
}
