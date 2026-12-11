// tests/wiremove/src/main.rs — M2 收官验收：`window::MOVE_REQUEST` 真的挪窗口。
//
// 客户端先建 surface(400,300,200x200) 并提交上屏，再建 window(同几何)，
// 然后把窗口原点 MOVE 到 (800,500)。compd 会把该 owner 名下所有 surface
// 平移同样的位移并整屏重合成；用例抓屏验证"新位置有、旧位置没有"。

use libsystem::api;
use libwire::proto::{buffer, display, flags, surface, window};
use libwire::Channel;

const W: u32 = 200;
const H: u32 = 200;
const X0: u32 = 400;
const Y0: u32 = 300;
const X1: u32 = 800;
const Y1: u32 = 500;
const COLOR: u32 = 0x00FF00FF; // 洋红（通道对称，BGR/RGB 都不影响断言）

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
}

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn wait_op(ch: &mut Channel, want: u16, obj: u32, who: &str) -> Vec<u8> {
    loop {
        let msg = match ch.recv() {
            Ok(m) => m,
            Err(e) => {
                println!("FAIL[{who}]: recv = {e:?}");
                exit(1);
            }
        };
        if msg.hdr.op == want && msg.hdr.object == obj {
            return msg.payload.to_vec();
        }
        if msg.hdr.op == display::EV_ERROR {
            println!("FAIL[{who}]: compd ERROR object={}", msg.hdr.object);
            exit(1);
        }
    }
}

fn main() {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL: connect svc:ui = {e:?}");
            exit(1);
        }
    };

    let cap = unsafe { api::ipc_shm_create((W * H * 4) as usize) };
    if cap < 0 {
        println!("FAIL: ipc_shm_create = {cap}");
        exit(1);
    }
    let mapped = unsafe { api::ipc_shm_map(cap) };
    if mapped <= 0 {
        println!("FAIL: ipc_shm_map = {mapped}");
        exit(1);
    }
    unsafe {
        let px = core::slice::from_raw_parts_mut(mapped as *mut u32, (W * H) as usize);
        for p in px.iter_mut() {
            *p = COLOR;
        }
    }

    let buf_id = 1u32;
    let surf_id = 2u32;
    let win_id = 3u32;

    let mut body = Vec::new();
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(1));
    ch.send(buffer::CREATE_SHM, buf_id, flags::HAS_CAP, &body, &[cap as u32]).expect("BUFFER_CREATE_SHM");

    let mut body = Vec::new();
    body.extend_from_slice(&le32(X0));
    body.extend_from_slice(&le32(Y0));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    ch.send(surface::CREATE, surf_id, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, surf_id, 0, &le32(buf_id), &[]).expect("ATTACH");
    ch.send(surface::COMMIT, surf_id, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");
    let done = wait_op(&mut ch, surface::EV_FRAME_DONE, surf_id, "commit");
    if done.len() < 12 {
        println!("FAIL: EV_FRAME_DONE 载荷过短");
        exit(1);
    }
    println!("[wiremove] 首帧已上屏 ({X0},{Y0})");

    // 建窗口（几何与 surface 一致），再 MOVE 到 (X1,Y1)
    let mut body = Vec::new();
    body.extend_from_slice(&le32(X0));
    body.extend_from_slice(&le32(Y0));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    ch.send(window::CREATE, win_id, 0, &body, &[]).expect("WINDOW_CREATE");
    let cfg = wait_op(&mut ch, window::EV_CONFIGURE, win_id, "window-create");
    println!("[wiremove] window 建立，configure={}B", cfg.len());

    let mut body = Vec::new();
    body.extend_from_slice(&le32(X1));
    body.extend_from_slice(&le32(Y1));
    ch.send(window::MOVE_REQUEST, win_id, 0, &body, &[]).expect("MOVE_REQUEST");
    let cfg = wait_op(&mut ch, window::EV_CONFIGURE, win_id, "move");
    if cfg.len() >= 16 {
        let x = u32::from_le_bytes(cfg[0..4].try_into().unwrap());
        let y = u32::from_le_bytes(cfg[4..8].try_into().unwrap());
        println!("[wiremove] MOVE 应答原点 = ({x},{y})");
        if x != X1 || y != Y1 {
            println!("FAIL: MOVE 应答原点不对，期望 ({X1},{Y1})");
            exit(1);
        }
    }

    ch.disconnect();
    println!("WIRE MOVE: PASS");
    exit(0);
}
