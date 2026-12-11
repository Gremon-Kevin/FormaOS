// tests/wirepaint/src/main.rs — M1 验收：客户端自己画一块像素，compd 把它上屏。
//
// 通路：SYS_SHM_CREATE → 填色 → BUFFER_CREATE_SHM(cap) → SURFACE_CREATE/ATTACH →
//       COMMIT → compd 的 fb_takeover + fb_blit → EV_FRAME_DONE。
// 用例随后抓 QEMU 屏幕，检查该矩形里出现客户端填的颜色。

use libsystem::api;
use libwire::proto::{buffer, flags, surface};
use libwire::Channel;

const W: u32 = 64;
const H: u32 = 64;
const X: u32 = 600;
const Y: u32 = 500;
/// 0x00RRGGBB，选洋红是为了和控制台的深色背景拉开差距。
const COLOR: u32 = 0x00FF00FF;

fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn main() {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL: connect svc:ui = {e:?}");
            exit(1);
        }
    };
    println!("ok: connected svc:ui client_id={} epoch={}", ch.client_id, ch.epoch);

    // 1) 建共享内存并填色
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
    println!("ok: shm {W}x{H} filled color=0x{COLOR:08X}");

    // 2) buffer 对象：载荷 w,h,stride,format，cap 随消息走
    let buf_id = 1u32;
    let mut body = Vec::new();
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    body.extend_from_slice(&le32(W)); // stride = w
    body.extend_from_slice(&le32(1)); // XRGB8888
    match ch.send(buffer::CREATE_SHM, buf_id, flags::HAS_CAP, &body, &[cap as u32]) {
        Ok(_) => {}
        Err(e) => {
            println!("FAIL: BUFFER_CREATE_SHM = {e:?}");
            exit(1);
        }
    }

    // 3) surface 对象：位置 + 尺寸
    let surf_id = 2u32;
    let mut body = Vec::new();
    body.extend_from_slice(&le32(X));
    body.extend_from_slice(&le32(Y));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    ch.send(surface::CREATE, surf_id, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, surf_id, 0, &le32(buf_id), &[]).expect("ATTACH");
    ch.send(surface::COMMIT, surf_id, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");
    println!("ok: 已提交 surface({X},{Y},{W},{H})");

    // 4) 等帧完成
    loop {
        let msg = match ch.recv() {
            Ok(m) => m,
            Err(e) => {
                println!("FAIL: recv = {e:?}");
                exit(1);
            }
        };
        match msg.hdr.op {
            surface::EV_FRAME_DONE => {
                if msg.hdr.object != surf_id {
                    continue;
                }
                // 诊断载荷:object / takeover rc / blit rc(M1 期由 compd 回填,
                // 否则上屏失败只能靠 screendump 事后猜)。
                let mut take_rc = 0i32;
                let mut blit_rc = 0i32;
                if msg.payload.len() >= 12 {
                    take_rc = i32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    blit_rc = i32::from_le_bytes(msg.payload[8..12].try_into().unwrap());
                }
                println!("ok: EV_FRAME_DONE object={surf_id} takeover={take_rc} blit={blit_rc}");
                if take_rc != 0 || blit_rc != 0 {
                    println!("FAIL: compd 未上屏 (takeover={take_rc} blit={blit_rc})");
                    exit(1);
                }
                break;
            }
            libwire::proto::display::EV_ERROR => {
                println!("FAIL: compd ERROR for op=0x{:04x}", msg.hdr.op);
                exit(1);
            }
            _ => continue,
        }
    }

    ch.disconnect();
    println!("WIRE PAINT: PASS");
    exit(0);
}
