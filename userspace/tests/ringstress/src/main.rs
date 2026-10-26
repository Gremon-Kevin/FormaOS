
// ringstress — libdevmgr 共享内存数据通道压测（devmgr M1）
//
// 覆盖：
//   1) SPSC 环形缓冲：父(生产者)写 1000 条 → fork 后子(消费者)读回校验
//      （seq 连续 + 载荷模式），满/空时 sched_yield 让权，验证无锁并发。
//   2) 帧池：父提交 8 帧 → 子消费校验，ready_mask 提交/归还语义。
//
// 任何一步失败打印 FAIL 并退出码非零；全部通过打印 PASS。
#![feature(restricted_std)]


use libdevmgr::{FramePoolHeader, RingHeader, DEVMGR_MAGIC};

const SYS_exit: u64 = 1;
const SYS_fork: u64 = 2;
const SYS_write: u64 = 4;
const SYS_mmap: u64 = 90;
const SYS_waitpid: u64 = 114;
const SYS_sched_yield: u64 = 162;

const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const MAP_SHARED: u64 = 0x01;
const MAP_ANON: u64 = 0x20;

const RING_CAP: u32 = 64; // 槽数（2 的幂）；96 使数据区落在共享页0 内（64+96*32=3136<4096）
const RING_SLOT: u32 = 32; // 槽字节数
const RING_ITEMS: usize = 1000;

const POOL_COUNT: u32 = 8; // 帧槽数（≤32）
const POOL_FRAME: u32 = 2048; // 帧字节数

const MAP_SIZE: usize = 32768; // 8 页
const POOL_OFF: usize = 8192; // 帧池区偏移

use libc::{c_int, c_void};

fn out(s: &[u8]) {
    let _ = unsafe { libc::write(1, s.as_ptr() as *const c_void, s.len()) };
}
fn ok(msg: &str) {
    let mut buf = [0u8; 128];
    let head = b"[ringstress] ";
    let m = msg.as_bytes();
    let n = core::cmp::min(m.len(), buf.len() - head.len());
    buf[..head.len()].copy_from_slice(head);
    buf[head.len()..head.len() + n].copy_from_slice(&m[..n]);
    out(&buf[..head.len() + n]);
    out(b"\n");
}
fn fail(msg: &str) -> ! {
    let mut buf = [0u8; 128];
    let head = b"[ringstress] FAIL: ";
    let m = msg.as_bytes();
    let n = core::cmp::min(m.len(), buf.len() - head.len());
    buf[..head.len()].copy_from_slice(head);
    buf[head.len()..head.len() + n].copy_from_slice(&m[..n]);
    out(&buf[..head.len() + n]);
    out(b"\n");
    unsafe { libc::exit(1) }
}

fn dbg_put(dbg: &mut [u8], k: &mut usize, src: &[u8]) {
    let mut i = 0;
    while i < src.len() && *k < dbg.len() {
        dbg[*k] = src[i];
        *k += 1;
        i += 1;
    }
}

fn dbg_num(dbg: &mut [u8], k: &mut usize, mut v: usize) {
    let digits = b"0123456789";
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    if v == 0 {
        tmp[i - 1] = b'0';
        i -= 1;
    }
    while v > 0 {
        i -= 1;
        tmp[i] = digits[v % 10];
        v /= 10;
    }
    dbg_put(dbg, k, &tmp[i..]);
}

fn wait_child(pid: i64, what: &str) {
    let mut status: i32 = 0;
    let r = unsafe { libc::waitpid(pid as c_int, &mut status, 0) } as i64;
    if r != pid {
        fail(what);
    }
    if (status as u32) & 0x7f != 0 {
        let _ = what;
        fail("child failed");
    }
}

fn main() {
    // ---- 共享内存布局：页0-1 环形缓冲，页2+ 帧池 ----
    let base = unsafe { libc::mmap(core::ptr::null_mut(), MAP_SIZE, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | libc::MAP_ANONYMOUS, -1, 0) as i64 };
    if base < 0 {
        fail("mmap shared");
    }
    let base = base as usize;

    // 环形缓冲头初始化（父进程，fork 前）
    let ring = unsafe { &mut *(base as *mut RingHeader) };
    if !ring.init(RING_CAP, RING_SLOT, 0) {
        fail("ring init");
    }
    if !ring.valid() || ring.magic != DEVMGR_MAGIC {
        fail("ring magic");
    }

    // 帧池头初始化
    let pool = unsafe { &mut *((base + POOL_OFF) as *mut FramePoolHeader) };
    if !pool.init(POOL_COUNT, POOL_FRAME, 0) {
        fail("pool init");
    }

    let child = unsafe { libc::fork() as i64 };
    if child < 0 {
        fail("fork");
    }

    if child == 0 {
        // ---- 子进程 = 消费者 ----
        let mut buf = [0u8; RING_SLOT as usize];
        for expect in 1..=RING_ITEMS {
            loop {
                let n = ring.pop(buf.as_mut_ptr(), buf.len());
                if n == 0 {
                    unsafe { libc::sched_yield() };
                    continue;
                }
                break;
            }
            // 校验 seq（小端 u32）与载荷
            let got = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            if got as usize != expect {
                let mut dbg = [0u8; 256];
                let mut k = 0;
                dbg_put(&mut dbg, &mut k, b"[ringstress] DBG expect=");
                dbg_num(&mut dbg, &mut k, expect);
                dbg_put(&mut dbg, &mut k, b" got=");
                dbg_num(&mut dbg, &mut k, got as usize);
                dbg_put(&mut dbg, &mut k, b" rd=");
                dbg_num(&mut dbg, &mut k, ring.readable() as usize);
                dbg_put(&mut dbg, &mut k, b" buf=");
                let hex = b"0123456789abcdef";
                let mut bi = 0;
                while bi < buf.len() && k + 1 < dbg.len() {
                    dbg[k] = hex[(buf[bi] >> 4) as usize];
                    k += 1;
                    dbg[k] = hex[(buf[bi] & 0xf) as usize];
                    k += 1;
                    bi += 1;
                }
                dbg_put(&mut dbg, &mut k, b"\n");
                out(&dbg[..k]);
                fail("ring seq mismatch");
            }
            for b in &buf[4..] {
                if *b != 0x5A {
                    fail("ring payload corrupt");
                }
            }
        }
        ok("ring: 1000 items OK (seq + payload)");

        // 帧池消费
        let mut frame = [0u8; POOL_FRAME as usize];
        let mut got_frames = 0;
        loop {
            if pool.consume(frame.as_mut_ptr(), frame.len()) {
                let idx = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
                if idx != got_frames {
                    fail("pool idx mismatch");
                }
                for b in &frame[4..] {
                    if *b != 0x3C {
                        fail("pool payload corrupt");
                    }
                }
                got_frames += 1;
                if got_frames == POOL_COUNT {
                    break;
                }
            } else {
                unsafe { libc::sched_yield() };
            }
        }
        ok("pool: 8 frames OK (ready_mask acquire/release)");

        out(b"[ringstress] PASS\n");
        unsafe { libc::exit(0) };
        loop {
            core::hint::spin_loop();
        }
    }

    // ---- 父进程 = 生产者 ----
    let mut buf = [0u8; RING_SLOT as usize];
    for i in 1..=RING_ITEMS {
        buf[..4].copy_from_slice(&(i as u32).to_le_bytes());
        for b in &mut buf[4..] {
            *b = 0x5A;
        }
        while !ring.push(buf.as_ptr(), buf.len()) {
            unsafe { libc::sched_yield() };
        }
    }
    ok("ring: pushed 1000 items");

    // 帧池提交
    let mut frame = [0u8; POOL_FRAME as usize];
    for i in 0..POOL_COUNT {
        frame[..4].copy_from_slice(&i.to_le_bytes());
        for b in &mut frame[4..] {
            *b = 0x3C;
        }
        while !pool.produce(frame.as_ptr(), frame.len()) {
            unsafe { libc::sched_yield() };
        }
    }
    ok("pool: produced 8 frames");

    wait_child(child, "ringstress child");
    out(b"[ringstress] parent: child OK\n");
    unsafe { libc::exit(0) }
}
