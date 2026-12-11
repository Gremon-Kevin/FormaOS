// tests/wiretest/src/main.rs — wire A0 自检：port 建连 + 双向消息（不依赖 compd、不碰 fd）。
//
// 本进程内起一个 `svc:wire-selftest` 端口扮演服务端，再用 libwire::Channel
// 以真实客户端路径（PORT_CREATE → NS_LOOKUP → HELLO → WELCOME）连上去，
// 然后跑一次 SYNC 往返与一次 GOODBYE 断开。

use libwire::proto::{display, flags, system, WireHdr, HDR_LEN, MAX_CAPS, MSG_MAX};
use libwire::Channel;
use libsystem::api;

/// A0 cap 往返用的固定块大小与 magic（"FORM" / 反码）。
const ECHO_SHM: usize = 4096;
const ECHO_MAGIC: u32 = 0x464F_524D;

fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn serve(port: i64) {
    let mut peer: i64 = -1;
    loop {
        let mut buf = [0u8; MSG_MAX];
        let mut caps = [0u32; MAX_CAPS];
        let rc = unsafe {
            api::port_recv(
                port,
                buf.as_mut_ptr(),
                buf.len(),
                caps.as_mut_ptr(),
                caps.len(),
            )
        };
        if rc < 0 {
            break; // 端口关掉或本端被回收
        }
        let hdr = match WireHdr::decode(&buf[..rc as usize]) {
            Some(h) => h,
            None => continue,
        };
        let payload = &buf[HDR_LEN..HDR_LEN + hdr.len as usize];

        match hdr.op {
            system::HELLO => {
                if hdr.capcnt == 0 {
                    continue;
                }
                peer = caps[0] as i64;
                // WELCOME: epoch, client_id, features + 全局快照尾巴（§2.3）
                let mut body = Vec::new();
                body.extend_from_slice(&1u32.to_le_bytes());
                body.extend_from_slice(&2u32.to_le_bytes());
                body.extend_from_slice(&0u32.to_le_bytes());
                body.extend_from_slice(&display::globals_body(&[
                    (display::atom::DISPLAY, 0, 1),
                    (display::atom::SEAT, 4, 1),
                ]));
                let reply = WireHdr::new(display::EV_WELCOME, 0, hdr.seq, body.len() as u32, 0);
                let mut out = Vec::from(reply.encode());
                out.extend_from_slice(&body);
                unsafe {
                    api::port_send(peer, out.as_ptr(), out.len(), core::ptr::null(), 0);
                }
            }
            // A0：ShmRegion cap 双向搬运。映射读回客户端写的 magic，
            // 再新建一块 ShmRegion 写回不同的 magic，把 cap 送回客户端。
            system::CAP_ECHO => {
                if peer < 0 || hdr.capcnt == 0 || caps[0] == 0 {
                    continue;
                }
                let cap_in = caps[0] as i64;
                let got = unsafe { api::ipc_shm_map(cap_in) };
                if got <= 0 {
                    println!("FAIL: server ipc_shm_map = {got}");
                    continue;
                }
                let magic = unsafe { core::ptr::read_volatile(got as *const u32) };
                if magic != ECHO_MAGIC {
                    println!("FAIL: server read magic=0x{magic:08X}");
                    continue;
                }
                let out_cap = unsafe { api::ipc_shm_create(ECHO_SHM as usize) };
                if out_cap <= 0 {
                    println!("FAIL: server ipc_shm_create = {out_cap}");
                    continue;
                }
                let out_ptr = unsafe { api::ipc_shm_map(out_cap) };
                if out_ptr <= 0 {
                    println!("FAIL: server ipc_shm_map(out) = {out_ptr}");
                    continue;
                }
                unsafe {
                    core::ptr::write_volatile(out_ptr as *mut u32, ECHO_MAGIC ^ 0xFFFF_FFFF);
                }
                let mut body = Vec::new();
                body.extend_from_slice(&(ECHO_MAGIC ^ 0xFFFF_FFFF).to_le_bytes());
                let reply = WireHdr::new(
                    display::EV_SYNC_DONE,
                    0,
                    hdr.seq,
                    body.len() as u32,
                    1,
                )
                .with_flags(flags::HAS_CAP);
                let out_cap_u32 = out_cap as u32;
                let mut out = Vec::from(reply.encode());
                out.extend_from_slice(&body);
                unsafe {
                    api::port_send(peer, out.as_ptr(), out.len(), &out_cap_u32, 1);
                }
            }
            display::SYNC if peer >= 0 => {
                let reply = WireHdr::new(display::EV_SYNC_DONE, 0, hdr.seq, hdr.len, 0);
                let mut out = Vec::from(reply.encode());
                out.extend_from_slice(payload);
                unsafe {
                    api::port_send(peer, out.as_ptr(), out.len(), core::ptr::null(), 0);
                }
            }
            system::GOODBYE => break,
            _ => {
                // 未知 op 必须回非致命 ERROR(EPROTONOSUPPORT)，而不是断开。
                if peer >= 0 && !hdr.is_event() {
                    let mut body = Vec::new();
                    body.extend_from_slice(&libwire::proto::err::EPROTONOSUPPORT.to_le_bytes());
                    body.extend_from_slice(&hdr.op.to_le_bytes());
                    let reply =
                        WireHdr::new(display::EV_ERROR, hdr.object, hdr.seq, body.len() as u32, 0);
                    let mut out = Vec::from(reply.encode());
                    out.extend_from_slice(&body);
                    unsafe {
                        api::port_send(peer, out.as_ptr(), out.len(), core::ptr::null(), 0);
                    }
                }
            }
        }
    }
}

/// 连真 compd 的 `svc:ui`：GET_VERSION + SYNC 往返。
fn svc_test() -> ! {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL: connect svc:ui = {e:?}");
            exit(1);
        }
    };
    println!("ok: connected svc:ui client_id={} epoch={}", ch.client_id, ch.epoch);

    let seq = ch.send(display::GET_VERSION, 0, flags::NEED_ACK, &[], &[]).expect("send version");
    let msg = ch.recv().expect("recv version");
    if msg.hdr.op != display::EV_VERSION || msg.hdr.seq != seq || msg.payload.len() < 4 {
        println!("FAIL: version reply op=0x{:04x}", msg.hdr.op);
        exit(1);
    }
    let abi_ver = u32::from_le_bytes(msg.payload[0..4].try_into().unwrap());
    println!("ok: compd abi={abi_ver}");

    let g = ch.get_globals();
    if g.is_empty() {
        println!("FAIL: GET_GLOBALS 返回空");
        exit(1);
    }
    println!("ok: compd globals={}", g.len());

    let seq = ch.send(display::SYNC, 0, flags::NEED_ACK, &11u32.to_le_bytes(), &[]).expect("send sync");
    let msg = ch.recv().expect("recv sync");
    if msg.hdr.op != display::EV_SYNC_DONE || msg.hdr.seq != seq {
        println!("FAIL: sync reply op=0x{:04x}", msg.hdr.op);
        exit(1);
    }
    println!("ok: svc:ui SYNC 往返");

    ch.disconnect();
    println!("WIRE SVC: PASS");
    exit(0);
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("svc") {
        svc_test();
    }
    self_test();
}

fn self_test() -> ! {
    let port = unsafe { api::port_create(0) };
    if port < 0 {
        println!("FAIL: port_create = {port}");
        exit(1);
    }
    let ns = unsafe { api::ns_create(b"wire-selftest\0".as_ptr()) };
    if ns < 0 {
        println!("FAIL: ns_create = {ns}");
        exit(1);
    }
    let rc = unsafe { api::ns_register(ns, port) };
    if rc < 0 {
        println!("FAIL: ns_register = {rc}");
        exit(1);
    }

    let server = std::thread::spawn(move || serve(port));

    let mut ch = match Channel::connect(b"wire-selftest\0") {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL: connect = {e:?}");
            exit(1);
        }
    };
    println!("ok: connected client_id={} epoch={}", ch.client_id, ch.epoch);

    // 1) 普通请求往返
    let seq = match ch.send(display::SYNC, 0, flags::NEED_ACK, &7u32.to_le_bytes(), &[]) {
        Ok(s) => s,
        Err(e) => {
            println!("FAIL: send = {e:?}");
            exit(1);
        }
    };
    let msg = match ch.recv() {
        Ok(m) => m,
        Err(e) => {
            println!("FAIL: recv = {e:?}");
            exit(1);
        }
    };
    if msg.hdr.op != display::EV_SYNC_DONE || msg.hdr.seq != seq {
        println!("FAIL: unexpected reply op=0x{:04x} seq={}", msg.hdr.op, msg.hdr.seq);
        exit(1);
    }
    println!("ok: SYNC 往返 seq={seq}");

    // 1b) ShmRegion cap 双向：客户端 → 服务端（校验 magic）→ 新 cap 回客户端。
    let shm = unsafe { api::ipc_shm_create(ECHO_SHM) };
    if shm <= 0 {
        println!("FAIL: ipc_shm_create = {shm}");
        exit(1);
    }
    let ptr = unsafe { api::ipc_shm_map(shm) };
    if ptr <= 0 {
        println!("FAIL: ipc_shm_map = {ptr}");
        exit(1);
    }
    unsafe { core::ptr::write_volatile(ptr as *mut u32, ECHO_MAGIC) };

    let seq = match ch.send(
        system::CAP_ECHO,
        0,
        flags::NEED_ACK,
        &[],
        &[shm as u32],
    ) {
        Ok(s) => s,
        Err(e) => {
            println!("FAIL: send CAP_ECHO = {e:?}");
            exit(1);
        }
    };
    let msg = match ch.recv() {
        Ok(m) => m,
        Err(e) => {
            println!("FAIL: recv CAP_ECHO = {e:?}");
            exit(1);
        }
    };
    if msg.hdr.op != display::EV_SYNC_DONE || msg.hdr.seq != seq || msg.caps.len() != 1 {
        println!(
            "FAIL: CAP_ECHO reply op=0x{:04x} seq={} caps={}",
            msg.hdr.op,
            msg.hdr.seq,
            msg.caps.len()
        );
        exit(1);
    }
    let want = ECHO_MAGIC ^ 0xFFFF_FFFF;
    let back = unsafe { api::ipc_shm_map(msg.caps[0] as i64) };
    if back <= 0 {
        println!("FAIL: map reply cap = {back}");
        exit(1);
    }
    let got = unsafe { core::ptr::read_volatile(back as *const u32) };
    if got != want || msg.payload.len() < 4 || u32::from_le_bytes(msg.payload[0..4].try_into().unwrap()) != want
    {
        println!("FAIL: CAP_ECHO magic back=0x{got:08X} want=0x{want:08X}");
        exit(1);
    }
    println!("ok: ShmRegion cap 双向（magic 0x{ECHO_MAGIC:08X} → 0x{got:08X}）");

    // 1c) WELCOME 尾巴的全局快照（§2.3）应可解析。
    if ch.globals.len() != 2 || ch.globals[0].0 != display::atom::DISPLAY {
        println!("FAIL: WELCOME globals = {:?}", ch.globals);
        exit(1);
    }
    println!("ok: WELCOME 带 globals={}", ch.globals.len());

    // 2) 未知 op 只回 ERROR，不断开
    match ch.send(0x0FEE, 0, 0, &[], &[]) {
        Ok(_) => {}
        Err(e) => {
            println!("FAIL: send unknown op = {e:?}");
            exit(1);
        }
    }
    let msg = ch.recv().expect("recv error reply");
    if msg.hdr.op != display::EV_ERROR {
        println!("FAIL: expected EV_ERROR, got 0x{:04x}", msg.hdr.op);
        exit(1);
    }
    println!("ok: 未知 op 回 ERROR 且连接存活");

    // 3) 断开：服务端应能收到 GOODBYE 并退出循环
    ch.disconnect();
    let _ = server.join();

    println!("WIRE A0: PASS");
    exit(0);
}
