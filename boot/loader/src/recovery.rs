//! Bootloader recovery console.
//!
//! Runs entirely in the UEFI loader (no kernel/rootfs). It is entered by F8
//! during the boot-key window, or automatically after the kernel failed to
//! load three times. It can retry boot, return to the menu, inspect ESP files,
//! reboot, or power off.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use uefi::proto::console::text::Key;
use uefi::runtime::{ResetType, reset};

use crate::display::Display;
use crate::lang;

pub enum RecoveryAction {
    Boot,
    Menu,
    Reset,
}

const COLOR_TEXT: [u8; 4] = [0xD8, 0xDE, 0xE9, 0xFF];
const COLOR_DIM: [u8; 4] = [0x90, 0x9A, 0xAA, 0xFF];
const COLOR_ACCENT: [u8; 4] = [0x7A, 0xC8, 0xFF, 0xFF];

pub fn serial_init() {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16 + 1, in("al") 0u8);
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16 + 3, in("al") 0x80u8);
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") 0x03u8);
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16 + 1, in("al") 0u8);
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16 + 3, in("al") 0x03u8);
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16 + 2, in("al") 0xC7u8);
        core::arch::asm!("out dx, al", in("dx") 0x3F8u16 + 4, in("al") 0x0Bu8);
    }
}

pub fn serial_try_read() -> Option<u8> {
    let lsr: u8;
    unsafe {
        core::arch::asm!("in al, dx", out("al") lsr, in("dx") 0x3F8u16 + 5);
    }
    if lsr & 1 == 0 {
        return None;
    }
    let b: u8;
    unsafe {
        core::arch::asm!("in al, dx", out("al") b, in("dx") 0x3F8u16);
    }
    Some(b)
}

fn serial_write(s: &str) {
    for b in s.bytes() {
        loop {
            let lsr: u8;
            unsafe {
                core::arch::asm!("in al, dx", out("al") lsr, in("dx") 0x3F8u16 + 5);
            }
            if lsr & 0x20 != 0 {
                break;
            }
        }
        unsafe {
            core::arch::asm!("out dx, al", in("dx") 0x3F8u16, in("al") b);
        }
    }
}

fn push_line(lines: &mut Vec<String>, s: String) {
    lines.push(s);
    if lines.len() > 18 {
        lines.remove(0);
    }
}

fn draw(display: &mut Display, lines: &[String], input: &str) {
    display.draw_gradient_bg();
    display.draw_text(32, 24, b"FormaOS bootloader recovery", &COLOR_ACCENT);
    display.draw_text(
        32,
        50,
        b"help: boot menu reboot shutdown cat <esp-file> clear",
        &COLOR_DIM,
    );
    let mut y = 86usize;
    for line in lines {
        display.draw_text(32, y, line.as_bytes(), &COLOR_TEXT);
        y += 22;
    }
    display.draw_text(32, y + 10, b"> ", &COLOR_ACCENT);
    let mut x = 56usize;
    for b in input.bytes() {
        let one = [b];
        display.draw_text(x, y + 10, &one, &COLOR_TEXT);
        x += 10;
    }
    display.flush();
}

fn execute(cmd: &str, lines: &mut Vec<String>, display: &mut Display) -> Option<RecoveryAction> {
    let mut parts = cmd.split_whitespace();
    let Some(name) = parts.next() else {
        return None;
    };
    match name {
        "help" | "?" => {
            push_line(lines, String::from("boot      - load default kernel and continue"));
            push_line(lines, String::from("menu      - return to the F12 boot menu"));
            push_line(lines, String::from("cat FILE  - print an ESP file (e.g. kernel.cfg)"));
            push_line(lines, String::from("reboot    - cold reboot"));
            push_line(lines, String::from("shutdown  - power off"));
            push_line(lines, String::from("clear     - clear console output"));
        }
        "boot" | "retry" => return Some(RecoveryAction::Boot),
        "menu" => return Some(RecoveryAction::Menu),
        "reboot" => return Some(RecoveryAction::Reset),
        "shutdown" => {
            reset(ResetType::SHUTDOWN, uefi::Status::SUCCESS, None);
        }
        "clear" => lines.clear(),
        "cat" => match parts.next() {
            Some(file) => match crate::loader::read_esp_file(file.as_bytes()) {
                Ok(data) => {
                    let text = core::str::from_utf8(&data).unwrap_or("<binary>");
                    for line in text.lines().take(12) {
                        push_line(lines, String::from(line));
                    }
                }
                Err(e) => push_line(lines, alloc::format!("cat {}: {}", file, e)),
            },
            None => push_line(lines, String::from("usage: cat <esp-file>")),
        },
        _ => push_line(lines, alloc::format!("unknown command: {}", name)),
    }
    draw(display, lines, "");
    None
}

/// Blocking line-based console. Returns where the caller should go next.
pub fn run(display: &mut Display, lang: &lang::Lang) -> RecoveryAction {
    let _ = lang;
    serial_init();
    serial_write("\r\nFormaOS bootloader recovery\r\n");
    serial_write("commands: boot menu reboot shutdown cat <file> clear\r\n");
    crate::menu::connect_input_controllers_pub();
    let mut lines: Vec<String> = Vec::new();
    push_line(&mut lines, String::from("rootfs/kernel not started; recovery is loader-resident"));
    let mut input = String::new();
    draw(display, &lines, &input);
    loop {
        let key = uefi::system::with_stdin(|stdin| stdin.read_key().ok().flatten());
        let Some(key) = key else {
            uefi::boot::stall(10_000);
            continue;
        };
        match key {
            Key::Printable(c) => {
                let ch = char::from(c);
                if ch == '\r' || ch == '\n' {
                    let cmd = input.trim().to_string();
                    input.clear();
                    if let Some(action) = execute(&cmd, &mut lines, display) {
                        return action;
                    }
                    draw(display, &lines, &input);
                } else if ch == '\u{8}' || ch == '\u{7f}' {
                    input.pop();
                    draw(display, &lines, &input);
                } else if ch >= ' ' && ch <= '~' && input.len() < 96 {
                    input.push(ch);
                    draw(display, &lines, &input);
                }
            }
            Key::Special(uefi::proto::console::text::ScanCode::ESCAPE) => {
                return RecoveryAction::Menu;
            }
            _ => {}
        }
    }
}

pub fn reset_reboot() -> ! {
    reset(ResetType::COLD, uefi::Status::SUCCESS, None)
}
