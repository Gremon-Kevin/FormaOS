// tests/wireinput/src/main.rs — M3 验收：seat 指针 + 键盘事件真的到客户端。
//
// 客户端开一个 300x240 的窗口（400,300），用 `seat::GET_POINTER` /
// `GET_KEYBOARD` 把自己的 event port 交给 compd，然后等四条事件：
//   1. EV_POINTER_ENTER（进入窗口，局部坐标）
//   2. EV_POINTER_MOTION
//   3. EV_POINTER_BUTTON（按下；这一步同时把焦点给了本窗口）
//   4. EV_KEYBOARD_KEY（按下 'A' 键的 Set-1 码 0x1E）
// 四条都到齐打印 `WIRE INPUT: PASS`，用例再核对事件内容/顺序。
//
// 事件载荷（wire seat）：
//   ENTER/MOTION: {x:i32, y:i32} 窗口局部坐标
//   BUTTON:       {button:u32, pressed:u32, x:i32, y:i32}
//   KEYBOARD_KEY: {scancode:u32, pressed:u32, modifiers:u32}

use libsystem::api;
use libwire::proto::{buffer, display, flags, seat, surface, window};
use libwire::Channel;

const W: u32 = 300;
const H: u32 = 240;
const X: u32 = 400;
const Y: u32 = 300;
const COLOR: u32 = 0x0000FFFF; // 青（通道对称）

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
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
    let mut body = Vec::new();
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(1));
    ch.send(buffer::CREATE_SHM, buf_id, flags::HAS_CAP, &body, &[cap as u32]).expect("BUFFER_CREATE_SHM");

    let mut body = Vec::new();
    body.extend_from_slice(&le32(X));
    body.extend_from_slice(&le32(Y));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    ch.send(surface::CREATE, surf_id, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, surf_id, 0, &le32(buf_id), &[]).expect("ATTACH");

    // 必须走真实的 window 路径：compd 的键盘只投给聚焦窗口的 owner，
    // 裸 surface 点上去也拿不到焦点（B4 把焦点收成了窗口级语义）。
    let win_id = 3u32;
    let mut body = Vec::new();
    body.extend_from_slice(&le32(X));
    body.extend_from_slice(&le32(Y));
    body.extend_from_slice(&le32(W));
    body.extend_from_slice(&le32(H));
    body.extend_from_slice(&le32(window::role::TOPLEVEL));
    body.extend_from_slice(&le32(0));
    body.extend_from_slice(&le32(0));
    body.extend_from_slice(&le32(window::deco::NONE));
    ch.send(window::CREATE, win_id, 0, &body, &[]).expect("WINDOW_CREATE");
    ch.send(window::ATTACH_SURFACE, win_id, 0, &le32(surf_id), &[]).expect("ATTACH_SURFACE");
    ch.send(surface::COMMIT, surf_id, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");

    // 等首帧完成，再注册 seat（避免窗口还没上屏就被指针撞上）
    loop {
        let msg = ch.recv().expect("recv commit");
        if msg.hdr.op == surface::EV_FRAME_DONE && msg.hdr.object == surf_id {
            break;
        }
        if msg.hdr.op == display::EV_ERROR {
            println!("FAIL: COMMIT 被拒 object={}", msg.hdr.object);
            exit(1);
        }
    }

    let events_cap = ch.events_cap() as u32;
    ch.send(seat::GET_POINTER, 0, flags::HAS_CAP, &[], &[events_cap]).expect("GET_POINTER");
    ch.send(seat::GET_KEYBOARD, 0, flags::HAS_CAP, &[], &[events_cap]).expect("GET_KEYBOARD");
    ch.send(seat::GET_TOUCH, 0, flags::HAS_CAP, &[], &[events_cap]).expect("GET_TOUCH");
    println!("WIRE INPUT READY");

    let (mut got_enter, mut got_motion, mut got_button, mut got_key) = (false, false, false, false);
    let (mut got_tdown, mut got_tmotion, mut got_tup) = (false, false, false);
    let mut tframe = 0u32;
    let mut saw_press = false;
    let mut key_sc = 0u32;
    let mut key_down = 0u32;

    loop {
        let msg = match ch.recv() {
            Ok(m) => m,
            Err(e) => {
                println!("FAIL: recv = {e:?}");
                exit(1);
            }
        };
        match msg.hdr.op {
            seat::EV_POINTER_ENTER => {
                if msg.payload.len() >= 8 {
                    let x = i32::from_le_bytes(msg.payload[0..4].try_into().unwrap());
                    let y = i32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    println!("[wireinput] ENTER local=({x},{y})");
                    if x < 0 || y < 0 || x as u32 >= W || y as u32 >= H {
                        println!("FAIL: ENTER 局部坐标越界 ({x},{y})");
                        exit(1);
                    }
                    got_enter = true;
                }
            }
            seat::EV_POINTER_MOTION => {
                if msg.payload.len() >= 8 {
                    let x = i32::from_le_bytes(msg.payload[0..4].try_into().unwrap());
                    let y = i32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    println!("[wireinput] MOTION local=({x},{y})");
                    got_motion = true;
                }
            }
            seat::EV_POINTER_BUTTON => {
                if msg.payload.len() >= 8 {
                    let b = u32::from_le_bytes(msg.payload[0..4].try_into().unwrap());
                    let d = u32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    println!("[wireinput] BUTTON b={b} pressed={d}");
                    got_button = true;
                    if d == 1 {
                        saw_press = true;
                    }
                }
            }
            seat::EV_KEYBOARD_KEY => {
                // 载荷现在是"内核解码后的字节"：u32 长度 + 字节（与 TTY 同一份
                // 解码结果）。不再有 scancode/down/mods 三元组。
                if msg.payload.len() >= 4 {
                    let n = (u32::from_le_bytes(msg.payload[0..4].try_into().unwrap()) as usize)
                        .min(msg.payload.len() - 4);
                    let first = if n > 0 { msg.payload[4] as u32 } else { 0 };
                    println!("[wireinput] KEY n={n} b0=0x{first:02x}");
                    got_key = true;
                    key_sc = first;
                    key_down = if n > 0 { 1 } else { 0 };
                }
            }
            seat::EV_POINTER_LEAVE => {
                println!("[wireinput] LEAVE");
            }
            seat::EV_TOUCH_DOWN | seat::EV_TOUCH_MOTION | seat::EV_TOUCH_UP => {
                if msg.payload.len() >= 12 {
                    let slot = u32::from_le_bytes(msg.payload[0..4].try_into().unwrap());
                    let x = i32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    let y = i32::from_le_bytes(msg.payload[8..12].try_into().unwrap());
                    let kind = if msg.hdr.op == seat::EV_TOUCH_DOWN {
                        "DOWN"
                    } else if msg.hdr.op == seat::EV_TOUCH_MOTION {
                        "MOTION"
                    } else {
                        "UP"
                    };
                    println!("[wireinput] TOUCH {kind} slot={slot} local=({x},{y})");
                    if x < 0 || y < 0 || x as u32 >= W || y as u32 >= H {
                        println!("FAIL: TOUCH 局部坐标越界 ({x},{y})");
                        exit(1);
                    }
                    if slot != 0 {
                        println!("FAIL: TOUCH slot={slot}（只合成单指，slot 应为 0）");
                        exit(1);
                    }
                    match msg.hdr.op {
                        seat::EV_TOUCH_DOWN => {
                            if got_tdown {
                                println!("FAIL: TOUCH DOWN 重复（一批只该有一次按下）");
                                exit(1);
                            }
                            got_tdown = true;
                        }
                        seat::EV_TOUCH_MOTION => {
                            if !got_tdown || got_tup {
                                println!("FAIL: TOUCH MOTION 出现在按下之前/抬起之后");
                                exit(1);
                            }
                            got_tmotion = true;
                        }
                        _ => {
                            got_tup = true;
                        }
                    }
                }
            }
            seat::EV_TOUCH_FRAME => {
                tframe += 1;
                println!("[wireinput] TOUCH FRAME #{tframe}");
            }
            _ => {}
        }
        if got_enter && got_motion && got_button && got_key && got_tdown && got_tmotion && got_tup
        {
            break;
        }
    }

    if !saw_press {
        println!("FAIL: 没收到按钮按下事件");
        exit(1);
    }
    if key_down != 1 || (key_sc != 0x1E && key_sc != 0x61 && key_sc != 0x41) {
        println!("FAIL: 键事件不对 b0=0x{key_sc:02x} down={key_down}（期望 'a'/'A' 字节）");
        exit(1);
    }
    if tframe < 3 {
        println!("FAIL: 触摸帧数不足 tframe={tframe}（DOWN/MOTION/UP 后应各有一条 FRAME）");
        exit(1);
    }

    ch.disconnect();
    println!("WIRE INPUT: PASS");
    exit(0);
}
