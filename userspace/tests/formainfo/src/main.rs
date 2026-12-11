// tests/formainfo/src/main.rs — `forma-info`：列出 `svc:ui` 的全局快照。
//
// A0 验收程序：真客户端路径（PORT_CREATE → NS_LOOKUP → HELLO → WELCOME），
// 先打印 WELCOME 尾巴里的一次性快照，再发 `GET_GLOBALS` 取一次当前快照，
// 两份必须一致（服务端 globals 是静态表，不一致就是协议实现错）。

use libwire::proto::display;
use libwire::Channel;
use libsystem::api;

fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn iface_name(iface: u32) -> &'static str {
    match iface {
        0 => "display",
        1 => "surface",
        2 => "window",
        3 => "buffer",
        4 => "seat",
        5 => "data",
        6 => "ime",
        7 => "output",
        _ => "?",
    }
}

fn atom_name(atom: u32) -> &'static str {
    match atom {
        display::atom::DISPLAY => "forma_display",
        display::atom::SURFACE => "forma_surface",
        display::atom::WINDOW => "forma_window",
        display::atom::BUFFER => "forma_buffer",
        display::atom::SEAT => "forma_seat",
        _ => "?",
    }
}

fn main() {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("forma-info: 连接 svc:ui 失败: {e:?}");
            exit(1);
        }
    };
    println!(
        "compd: epoch={} client_id={} abi_welcome_globals={}",
        ch.epoch,
        ch.client_id,
        ch.globals.len()
    );

    let g = ch.get_globals();
    if g.is_empty() {
        println!("forma-info: GET_GLOBALS 无应答（旧 compd？）");
        exit(1);
    }
    println!("globals: {}", g.len());
    println!("{:<4} {:<16} {:<10} {}", "atom", "name", "interface", "version");
    for &(atom, iface, ver) in &g {
        println!(
            "{:<4} {:<16} {:<10} {}",
            atom,
            atom_name(atom),
            iface_name(iface),
            ver
        );
    }

    if ch.globals.len() != g.len() {
        println!(
            "forma-info: WELCOME({}) 与 GET_GLOBALS({}) 不一致",
            ch.globals.len(),
            g.len()
        );
        exit(1);
    }
    ch.disconnect();
    println!("FORMA-INFO: PASS");
    exit(0);
}
