// tests/winhold/src/main.rs — W-a/W-b 交互验收的对端程序。
//
// 建一个 SSD toplevel（(200,200) 400×300，内容区纯色），然后**留在那里**：
// 交互式 WM 的拖动/缩放/关闭/任务栏都需要一个活着的窗口当靶子。
// 每条 EV_CONFIGURE 打印一行，松手后的最终几何由用例断言。

use libsystem::api;
use libwire::proto::{buffer, display, flags, seat, surface, window};
use libwire::Channel;

const CW: u32 = 400;
const CH: u32 = 272; // 内容区：窗口 400×300，扣掉 28px 标题栏
const BAR: u32 = 28;
const WX: u32 = 200;
const WY: u32 = 200;
const WW: u32 = 400;
const WH: u32 = CH + BAR;
const COLOR: u32 = 0x0020_6030;

const WIN: u32 = 3;
const SURF: u32 = 2;
const BUF: u32 = 1;

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn main() {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(_) => unsafe { libc::exit(1) },
    };

    // 键盘事件注册：`winshell` 用它验内核 autorepeat（按住一个键应收到
    // 多条 EV_KEYBOARD_KEY，而不是一条）。
    let ev_cap = ch.events_cap();
    ch.send(
        seat::GET_KEYBOARD,
        0,
        flags::HAS_CAP,
        &[],
        &[ev_cap as u32],
    )
    .expect("GET_KEYBOARD");
    let cap = unsafe { api::ipc_shm_create((CW * CH * 4) as usize) };
    if cap < 0 {
        unsafe { libc::exit(1) };
    }
    let mapped = unsafe { api::ipc_shm_map(cap) };
    if mapped <= 0 {
        unsafe { libc::exit(1) };
    }
    unsafe {
        let px = core::slice::from_raw_parts_mut(mapped as *mut u32, (CW * CH) as usize);
        px.fill(COLOR);
    }

    let mut body = Vec::new();
    body.extend_from_slice(&le32(CW));
    body.extend_from_slice(&le32(CH));
    body.extend_from_slice(&le32(CW));
    body.extend_from_slice(&le32(1));
    ch.send(buffer::CREATE_SHM, BUF, flags::HAS_CAP, &body, &[cap as u32])
        .expect("BUFFER_CREATE_SHM");

    let mut body = Vec::new();
    body.extend_from_slice(&le32(WX));
    body.extend_from_slice(&le32(WY + BAR));
    body.extend_from_slice(&le32(CW));
    body.extend_from_slice(&le32(CH));
    ch.send(surface::CREATE, SURF, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, SURF, 0, &le32(BUF), &[]).expect("ATTACH");

    let mut body = Vec::new();
    body.extend_from_slice(&le32(WX));
    body.extend_from_slice(&le32(WY));
    body.extend_from_slice(&le32(WW));
    body.extend_from_slice(&le32(WH));
    body.extend_from_slice(&le32(window::role::TOPLEVEL));
    body.extend_from_slice(&le32(0));
    body.extend_from_slice(&le32(window::wflags::GROUP_RAISE));
    body.extend_from_slice(&le32(window::deco::SSD));
    ch.send(window::CREATE, WIN, 0, &body, &[]).expect("WINDOW_CREATE");
    ch.send(window::ATTACH_SURFACE, WIN, 0, &le32(SURF), &[]).expect("ATTACH_SURFACE");
    ch.send(surface::COMMIT, SURF, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");

    println!("WINHOLD READY x={WX} y={WY} w={WW} h={WH}");
    loop {
        let msg = match ch.recv() {
            Ok(m) => m,
            Err(_) => unsafe { libc::exit(1) },
        };
        match msg.hdr.op {
            window::EV_CONFIGURE => {
                let p = &msg.payload;
                if p.len() >= 20 {
                    let x = u32::from_le_bytes(p[0..4].try_into().unwrap());
                    let y = u32::from_le_bytes(p[4..8].try_into().unwrap());
                    let w = u32::from_le_bytes(p[8..12].try_into().unwrap());
                    let h = u32::from_le_bytes(p[12..16].try_into().unwrap());
                    println!("WINHOLD CONFIGURE x={x} y={y} w={w} h={h}");
                }
            }
            window::EV_CLOSE_REQUEST => {
                println!("WINHOLD CLOSE");
                let _ = ch.send(window::DESTROY, WIN, 0, &[], &[]);
                let _ = ch.send(surface::DESTROY, SURF, 0, &[], &[]);
                unsafe { libc::exit(0) };
            }
            seat::EV_KEYBOARD_KEY => {
                let p = &msg.payload;
                if p.len() >= 4 {
                    let n = u32::from_le_bytes(p[0..4].try_into().unwrap()) as usize;
                    if p.len() >= 4 + n {
                        let mut s = String::new();
                        for b in &p[4..4 + n] {
                            if *b >= 0x20 && *b < 0x7f {
                                s.push(*b as char);
                            } else {
                                s.push('.');
                            }
                        }
                        println!("WINHOLD KEY n={n} text={s}");
                    }
                }
            }
            display::EV_ERROR => {}
            _ => {}
        }
    }
}
