// tests/winroles/src/main.rs — B4 验收：window 角色 / 装饰归属 / 状态机 / 焦点。
//
// 走一遍真实协议面：
//   CREATE(role=toplevel, deco=SSD) → ATTACH_SURFACE → MAXIMIZED → 还原 →
//   SET_DECORATION(CSD→SSD) → FOCUS → MOVE_REQUEST（surface 必须跟着走）→
//   CREATE(role=popup, 请求 SSD，必须被降级成 NONE) → SET_DECORATION 裁决回包。
// 每个变化都打印成一行，交给用例做断言；像素断言（SSD 标题栏/内容区）另抓屏。

use libsystem::api;
use libwire::proto::{buffer, display, flags, surface, window};
use libwire::Channel;

const CW: u32 = 320;
const CH: u32 = 200;
const BAR: u32 = 28;
const WX: u32 = 100;
const WY: u32 = 100;
const WW: u32 = 360;
const WH: u32 = CH + BAR;
const COLOR: u32 = 0x0020_4080;

const WIN: u32 = 3;
const POPUP: u32 = 4;
const SURF: u32 = 2;
const BUF: u32 = 1;

fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn u32_at(p: &[u8], off: usize) -> u32 {
    if p.len() >= off + 4 {
        u32::from_le_bytes(p[off..off + 4].try_into().unwrap())
    } else {
        0
    }
}

/// 等一条事件；返回 `(op, object, payload)`。别的消息直接忽略。
fn wait_event(ch: &mut Channel, object: u32, want: u16) -> (u32, Vec<u8>) {
    loop {
        let msg = match ch.recv() {
            Ok(m) => m,
            Err(e) => {
                println!("WINROLES FAIL: recv = {e:?}");
                exit(1);
            }
        };
        if msg.hdr.op == want && msg.hdr.object == object {
            return (msg.hdr.object, msg.payload);
        }
    }
}

/// 等 EV_CONFIGURE 并解析 x,y,w,h,state（state 是 B4 追加的第 5 个字）。
fn wait_conf(ch: &mut Channel, object: u32) -> (u32, u32, u32, u32, u32) {
    let (_, p) = wait_event(ch, object, window::EV_CONFIGURE);
    let x = u32::from_le_bytes(p[0..4].try_into().unwrap());
    let y = u32::from_le_bytes(p[4..8].try_into().unwrap());
    let w = u32::from_le_bytes(p[8..12].try_into().unwrap());
    let h = u32::from_le_bytes(p[12..16].try_into().unwrap());
    let st = if p.len() >= 20 {
        u32::from_le_bytes(p[16..20].try_into().unwrap())
    } else {
        0
    };
    (x, y, w, h, st)
}

fn main() {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("WINROLES FAIL: connect svc:ui = {e:?}");
            exit(1);
        }
    };

    // 内容区 buffer：纯色，便于抓屏验证"标题栏下面才是内容"。
    let cap = unsafe { api::ipc_shm_create((CW * CH * 4) as usize) };
    if cap < 0 {
        println!("WINROLES FAIL: ipc_shm_create = {cap}");
        exit(1);
    }
    let mapped = unsafe { api::ipc_shm_map(cap) };
    if mapped <= 0 {
        println!("WINROLES FAIL: ipc_shm_map = {mapped}");
        exit(1);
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

    // surface 放在窗口内容区（窗口 y + 标题栏高度）。
    let mut body = Vec::new();
    body.extend_from_slice(&le32(WX));
    body.extend_from_slice(&le32(WY + BAR));
    body.extend_from_slice(&le32(CW));
    body.extend_from_slice(&le32(CH));
    ch.send(surface::CREATE, SURF, 0, &body, &[]).expect("SURFACE_CREATE");
    ch.send(surface::ATTACH, SURF, 0, &le32(BUF), &[]).expect("ATTACH");

    // CREATE：16 字节几何 + role/parent/flags/deco（32 字节段尾追加）。
    let mut body = Vec::new();
    body.extend_from_slice(&le32(WX));
    body.extend_from_slice(&le32(WY));
    body.extend_from_slice(&le32(WW));
    body.extend_from_slice(&le32(WH));
    body.extend_from_slice(&le32(window::role::TOPLEVEL));
    body.extend_from_slice(&le32(0)); // parent
    body.extend_from_slice(&le32(window::wflags::GROUP_RAISE));
    body.extend_from_slice(&le32(window::deco::SSD));
    ch.send(window::CREATE, WIN, 0, &body, &[]).expect("WINDOW_CREATE");
    let (x, y, w, h, st) = wait_conf(&mut ch, WIN);
    println!(
        "WINROLES CREATE x={x} y={y} w={w} h={h} state=0x{st:x} ssd_req=1"
    );

    // 内容挂到窗口：此后窗口平移/状态变化要带着它走。
    ch.send(window::ATTACH_SURFACE, WIN, 0, &le32(SURF), &[]).expect("ATTACH_SURFACE");
    ch.send(surface::COMMIT, SURF, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT");
    let _ = wait_event(&mut ch, SURF, surface::EV_FRAME_DONE);

    // 最大化：几何必须是整个输出，state 带 MAXIMIZED。
    ch.send(window::SET_STATE, WIN, 0, &le32(window::state::MAXIMIZED), &[]).expect("SET_STATE max");
    let (x, y, w, h, st) = wait_conf(&mut ch, WIN);
    println!("WINROLES MAX x={x} y={y} w={w} h={h} state=0x{st:x}");

    // 还原：必须回到 CREATE 的浮动几何。
    ch.send(window::SET_STATE, WIN, 0, &le32(0), &[]).expect("SET_STATE restore");
    let (x, y, w, h, st) = wait_conf(&mut ch, WIN);
    println!("WINROLES RESTORE x={x} y={y} w={w} h={h} state=0x{st:x}");

    // 装饰请求：CSD → 接受 CSD；再要求 SSD → 接受 SSD（toplevel 可以 SSD）。
    ch.send(window::SET_DECORATION, WIN, 0, &le32(window::deco::CSD), &[]).expect("SET_DECO csd");
    let (_, p) = wait_event(&mut ch, WIN, window::EV_DECORATION);
    println!("WINROLES DECO req=csd granted={}", u32_at(&p, 0));
    ch.send(window::SET_DECORATION, WIN, 0, &le32(window::deco::SSD), &[]).expect("SET_DECO ssd");
    let (_, p) = wait_event(&mut ch, WIN, window::EV_DECORATION);
    println!("WINROLES DECO req=ssd granted={}", u32_at(&p, 0));

    // 焦点：FOCUS 之后 CONFIGURE 的 state 必须带 FOCUSED。
    ch.send(window::FOCUS, WIN, 0, &[], &[]).expect("FOCUS");
    let (x, y, w, h, st) = wait_conf(&mut ch, WIN);
    println!("WINROLES FOCUS x={x} y={y} w={w} h={h} state=0x{st:x}");

    // popup：请求 SSD 必须被降级成 NONE（服务器不替 popup 画标题栏）。
    let mut body = Vec::new();
    body.extend_from_slice(&le32(WX + 40));
    body.extend_from_slice(&le32(WY + 40));
    body.extend_from_slice(&le32(120));
    body.extend_from_slice(&le32(80));
    body.extend_from_slice(&le32(window::role::POPUP));
    body.extend_from_slice(&le32(WIN));
    body.extend_from_slice(&le32(0));
    body.extend_from_slice(&le32(window::deco::SSD));
    ch.send(window::CREATE, POPUP, 0, &body, &[]).expect("POPUP_CREATE");
    let (px, py, pw, ph, pst) = wait_conf(&mut ch, POPUP);
    println!("WINROLES POPUP x={px} y={py} w={pw} h={ph} state=0x{pst:x}");
    ch.send(window::SET_DECORATION, POPUP, 0, &le32(window::deco::SSD), &[]).expect("POPUP_DECO");
    let (_, p) = wait_event(&mut ch, POPUP, window::EV_DECORATION);
    println!("WINROLES POPUP DECO req=ssd granted={}", u32_at(&p, 0));

    // 平移到干净桌面区域（Workbench 窗口之外），并让 surface 跟着走。
    let mut body = Vec::new();
    body.extend_from_slice(&le32(60));
    body.extend_from_slice(&le32(850));
    ch.send(window::MOVE_REQUEST, WIN, 0, &body, &[]).expect("MOVE");
    let (x, y, w, h, st) = wait_conf(&mut ch, WIN);
    println!("WINROLES MOVE x={x} y={y} w={w} h={h} state=0x{st:x}");

    // 最后提交一帧内容（移动后 surface 位置已由 compd 平移）。
    ch.send(surface::COMMIT, SURF, flags::FRAME_BOUNDARY, &[], &[]).expect("COMMIT2");
    let _ = wait_event(&mut ch, SURF, surface::EV_FRAME_DONE);

    ch.disconnect();
    println!("WINROLES PASS");
    exit(0);
}
