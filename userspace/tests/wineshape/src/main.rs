// tests/wineshape/src/main.rs — V5 合成语义验收：客户端 alpha 当形状（圆角裁剪）
// + compd 侧窗口阴影。
//
// 客户端只做一件事：交一块 alpha 通道画成圆角矩形的 surface。compd 必须
// ① 用客户端 alpha 裁形（圆角外不画内容），② 在窗口下面铺一张阴影贴图。
// 判定由用例抓屏完成（角点不得是内容色，窗口外侧必须比桌面底色暗）。

use libsystem::api;
use libwire::proto::{buffer, flags, surface};
use libwire::Channel;

const W: u32 = 320;
const H: u32 = 160;
const X: u32 = 60;
const Y: u32 = 900;
const RADIUS: i32 = 24;
/// ARGB：不透明橙。alpha = 0xFF 才不会被 alpha_cut 裁掉。
const FILL: u32 = 0xFFFF_8800;

fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// 圆角矩形内部判定（像素中心采样，圆角矩形 SDF）。
fn inside(p: i32, q: i32) -> bool {
    let (px, py) = (p as f32 + 0.5, q as f32 + 0.5);
    let hw = W as f32 * 0.5;
    let hh = H as f32 * 0.5;
    let r = RADIUS as f32;
    let qx = (px - hw).abs() - (hw - r);
    let qy = (py - hh).abs() - (hh - r);
    let mx = qx.max(0.0);
    let my = qy.max(0.0);
    (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - r <= 0.0
}

fn main() {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("WINESHAPE FAIL: connect svc:ui = {e:?}");
            exit(1);
        }
    };
    println!("WINESHAPE: connected client_id={} epoch={}", ch.client_id, ch.epoch);

    let cap = unsafe { api::ipc_shm_create((W * H * 4) as usize) };
    if cap < 0 {
        println!("WINESHAPE FAIL: ipc_shm_create = {cap}");
        exit(1);
    }
    let mapped = unsafe { api::ipc_shm_map(cap) };
    if mapped <= 0 {
        println!("WINESHAPE FAIL: ipc_shm_map = {mapped}");
        exit(1);
    }
    unsafe {
        let px = core::slice::from_raw_parts_mut(mapped as *mut u32, (W * H) as usize);
        for row in 0..H as i32 {
            for col in 0..W as i32 {
                px[(row as u32 * W + col as u32) as usize] =
                    if inside(col, row) { FILL } else { 0 };
            }
        }
    }
    println!("WINESHAPE READY at=({X},{Y}) size={W}x{H} radius={RADIUS}");

    let buf_id = 1u32;
    let mut body = Vec::new();
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(2)); // ARGB8888：声明 alpha 有意义（compd 才裁形）
    ch.send(buffer::CREATE_SHM, buf_id, flags::HAS_CAP, &body, &[cap as u32])
        .expect("BUFFER_CREATE_SHM");

    let surf_id = 2u32;
    let mut body = Vec::new();
    body.extend_from_slice(&le32(X));
    body.extend_from_slice(&le32(Y));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    ch.send(surface::CREATE, surf_id, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, surf_id, 0, &le32(buf_id), &[]).expect("ATTACH");
    ch.send(surface::COMMIT, surf_id, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");

    loop {
        let msg = match ch.recv() {
            Ok(m) => m,
            Err(e) => {
                println!("WINESHAPE FAIL: recv = {e:?}");
                exit(1);
            }
        };
        match msg.hdr.op {
            surface::EV_FRAME_DONE => {
                if msg.hdr.object != surf_id {
                    continue;
                }
                let mut take_rc = 0i32;
                let mut blit_rc = 0i32;
                if msg.payload.len() >= 12 {
                    take_rc = i32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    blit_rc = i32::from_le_bytes(msg.payload[8..12].try_into().unwrap());
                }
                if take_rc != 0 || blit_rc != 0 {
                    println!("WINESHAPE FAIL: 未上屏 takeover={take_rc} blit={blit_rc}");
                    exit(1);
                }
                break;
            }
            libwire::proto::display::EV_ERROR => {
                println!("WINESHAPE FAIL: compd ERROR op=0x{:04x}", msg.hdr.op);
                exit(1);
            }
            _ => continue,
        }
    }

    ch.disconnect();
    println!("WINESHAPE PASS");
    exit(0);
}
