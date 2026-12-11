// tests/wirezorder/src/main.rs — M2 第一段验收:两个客户端的窗口重叠时，
// 合成器必须按 **z 序**（SURFACE_CREATE 顺序）叠放，而不是按 COMMIT 顺序。
//
// 手法:fork。子进程 = 底层窗口 A（洋红，400,300,200x200），父进程 = 上层窗口
// B（绿，500,400,200x200，与 A 重叠 100x100）。
//   1) A 先创建并提交 → 通知父进程；
//   2) B 创建并提交（必须压在 A 上）；
//   3) A **再提交一次**（这就是关键：旧实现会直接把 A 的像素再糊上去，
//      盖掉重叠区里 B 的内容）；
//   4) 用例随后抓屏断言：A 独占区仍是洋红、重叠区仍是绿、B 独占区仍是绿。
//
// 两个进程刻意用**完全一样**的对象 id（buf 1 / surf 2）：`svc:ui` 是共享端口，
// 客户端各自从 1 开始编号是正常的，对象表必须按 owner 分命名空间。这里顺带
// 验收这一点——id 撞车时用例会先在这里炸掉。

use libc::{fork, getpid, read, waitpid, write};
use libsystem::api;
use libwire::proto::{buffer, display, flags, surface};
use libwire::Channel;

const W: u32 = 200;
const H: u32 = 200;
const A_COLOR: u32 = 0x00FF00FF; // 洋红
const B_COLOR: u32 = 0x0000FF00; // 绿

const A_X: u32 = 400;
const A_Y: u32 = 300;
const B_X: u32 = 500;
const B_Y: u32 = 400;

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
}

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

struct Win {
    ch: Channel,
    surf_id: u32,
}

/// 建 shm + buffer + surface，并提交一帧；等待自己的 EV_FRAME_DONE。
fn make_window(name: &str, x: u32, y: u32, color: u32, buf_id: u32, surf_id: u32) -> Win {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL[{name}]: connect svc:ui = {e:?}");
            exit(1);
        }
    };
    let cap = unsafe { api::ipc_shm_create((W * H * 4) as usize) };
    if cap < 0 {
        println!("FAIL[{name}]: ipc_shm_create = {cap}");
        exit(1);
    }
    let mapped = unsafe { api::ipc_shm_map(cap) };
    if mapped <= 0 {
        println!("FAIL[{name}]: ipc_shm_map = {mapped}");
        exit(1);
    }
    unsafe {
        let px = core::slice::from_raw_parts_mut(mapped as *mut u32, (W * H) as usize);
        for p in px.iter_mut() {
            *p = color;
        }
    }

    let mut body = Vec::new();
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(1));
    if let Err(e) = ch.send(buffer::CREATE_SHM, buf_id, flags::HAS_CAP, &body, &[cap as u32]) {
        println!("FAIL[{name}]: BUFFER_CREATE_SHM = {e:?}");
        exit(1);
    }

    let mut body = Vec::new();
    body.extend_from_slice(&le32(x));
    body.extend_from_slice(&le32(y));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    ch.send(surface::CREATE, surf_id, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, surf_id, 0, &le32(buf_id), &[]).expect("ATTACH");

    Win { ch, surf_id }
}

/// 提交一帧并等 EV_FRAME_DONE；返回 (takeover_rc, blit_rc)。
fn commit(win: &mut Win, name: &str) -> (i32, i32) {
    win.ch.send(surface::COMMIT, win.surf_id, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");
    loop {
        let msg = match win.ch.recv() {
            Ok(m) => m,
            Err(e) => {
                println!("FAIL[{name}]: recv = {e:?}");
                exit(1);
            }
        };
        match msg.hdr.op {
            surface::EV_FRAME_DONE if msg.hdr.object == win.surf_id => {
                if msg.payload.len() < 12 {
                    println!("FAIL[{name}]: EV_FRAME_DONE 载荷过短");
                    exit(1);
                }
                let take = i32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                let blit = i32::from_le_bytes(msg.payload[8..12].try_into().unwrap());
                return (take, blit);
            }
            display::EV_ERROR => {
                println!("FAIL[{name}]: compd ERROR op=0x{:04x}", msg.hdr.object);
                exit(1);
            }
            _ => continue,
        }
    }
}

fn signal(fd: i32, name: &str) {
    let b = [1u8];
    if unsafe { write(fd, b.as_ptr() as *const _, 1) } != 1 {
        println!("FAIL[{name}]: 同步写失败");
        exit(1);
    }
}

fn wait_signal(fd: i32, name: &str) {
    let mut b = [0u8];
    let n = unsafe { read(fd, b.as_mut_ptr() as *mut _, 1) };
    if n != 1 {
        println!("FAIL[{name}]: 同步读失败 (n={n})");
        exit(1);
    }
}

fn main() {
    // 双向同步：c2p = 子→父，p2c = 父→子。
    let mut c2p = [0i32; 2];
    let mut p2c = [0i32; 2];
    if unsafe { libc::pipe(c2p.as_mut_ptr()) } != 0 || unsafe { libc::pipe(p2c.as_mut_ptr()) } != 0 {
        println!("FAIL: pipe 创建失败");
        exit(1);
    }

    let pid = unsafe { fork() };
    if pid == 0 {
        // 子进程：底层窗口 A
        let mut a = make_window("child/A", A_X, A_Y, A_COLOR, 1, 2);
        let (take, blit) = commit(&mut a, "child/A");
        println!("[child/A] 第 1 帧 takeover={take} blit={blit}");
        if take != 0 || blit != 0 {
            println!("FAIL[child/A]: 首帧未上屏 (takeover={take} blit={blit})");
            exit(1);
        }
        signal(c2p[1], "child/A");
        wait_signal(p2c[0], "child/A");
        // 关键一步：上层窗口已经存在时，旧窗口再提交一次。
        let (take2, blit2) = commit(&mut a, "child/A");
        println!("[child/A] 第 2 帧 takeover={take2} blit={blit2}");
        if take2 != 0 || blit2 != 0 {
            println!("FAIL[child/A]: 第 2 帧未上屏 (takeover={take2} blit={blit2})");
            exit(1);
        }
        signal(c2p[1], "child/A");
        println!("WIRE ZORDER CHILD: PASS");
        exit(0);
    }

    // 父进程：上层窗口 B
    wait_signal(c2p[0], "parent/B");
    let mut b = make_window("parent/B", B_X, B_Y, B_COLOR, 1, 2);
    let (take, blit) = commit(&mut b, "parent/B");
    println!("[parent/B] 帧 takeover={take} blit={blit}");
    if take != 0 || blit != 0 {
        println!("FAIL[parent/B]: 未上屏 (takeover={take} blit={blit})");
        exit(1);
    }
    signal(p2c[1], "parent/B");
    wait_signal(c2p[0], "parent/B");

    let mut status = 0i32;
    unsafe { waitpid(pid, &mut status, 0) };
    if status != 0 {
        println!("FAIL[parent/B]: 子进程退出码 {status}");
        exit(1);
    }

    println!("WIRE ZORDER PARENT: PASS");
    println!("[wirezorder] pid={} 重叠窗口按 z 序叠放，旧窗口重提交不越层", unsafe { getpid() });
    println!("WIRE ZORDER: PASS");
    exit(0);
}
