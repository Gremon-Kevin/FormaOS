// gdbstub.rs - GDB Remote Serial Protocol (RSP) stub, M2
//
// 支持命令：? g G m M c s Z0 z0 Z1 z1
// 寄存器帧（x86_64 New-ABI）：rax rbx rcx rdx rsi rdi rbp rsp
//   r8 r9 r10 r11 r12 r13 r14 r15 rip eflags cs ss
// M2：完整寄存器从 TrapFrame 取；硬件断点走 DR0-DR3。

use crate::idt::TrapFrame;
use crate::debug::gdb_break::BreakTable;
use crate::debug::gdb_io;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub static mut BREAKS: BreakTable = BreakTable::new();

/// 启动 gdb stub 会话（完整 TrapFrame）。
/// 返回 true=continue，false=single step。
pub fn enter_full(f: &mut TrapFrame, sig: u8) -> bool {
    gdb_io::init();
    send_packet(&format!("S{:02x}", sig));

    loop {
        let pkt = match recv_packet() {
            Some(p) => p,
            None => continue,
        };
        let cmd = pkt.as_bytes();
        if cmd.is_empty() { send_packet("OK"); continue; }

        match cmd[0] {
            b'?' => send_packet(&format!("S{:02x}", sig)),
            b'g' => send_packet(&regs_to_hex(f)),
            b'G' => { regs_from_hex(&pkt[1..], f); send_packet("OK"); }
            b'm' => {
                if let Some((addr, len)) = parse_m(&pkt[1..]) { send_mem(addr, len); }
                else { send_packet("E01"); }
            }
            b'M' => {
                if let Some((addr, len, data)) = parse_M(&pkt[1..]) { write_mem(addr, len, &data); send_packet("OK"); }
                else { send_packet("E02"); }
            }
            b'Z' | b'z' => {
                let set = cmd[0] == b'Z';
                if let Some(kind) = parse_Z_kind(&pkt[1..]) {
                    if kind == 0 {
                        // 软件断点
                        if let Some(addr) = parse_Z_addr(&pkt[1..]) {
                            unsafe { if set { BREAKS.set(addr); } else { BREAKS.clear(addr); } }
                            send_packet("OK");
                        } else { send_packet("E03"); }
                    } else if kind == 1 {
                        // 硬件断点（DR0-DR3）
                        if let Some(addr) = parse_Z_addr(&pkt[1..]) {
                            hw_break(set, addr);
                            send_packet("OK");
                        } else { send_packet("E03"); }
                    } else {
                        send_packet("");
                    }
                } else { send_packet("E03"); }
            }
            b'c' => {
                unsafe { BREAKS.restore_hit(f.rip); }
                send_packet("OK");
                return true;
            }
            b's' => {
                unsafe { BREAKS.restore_hit(f.rip); }
                send_packet("OK");
                return false;
            }
            b'q' => {
                // gdb feature negotiation
                if pkt[1..].starts_with("Supported") {
                    send_packet("PacketSize=4000;vContSupported+;multiprocess+");
                } else if pkt[1..].starts_with("C") {
                    send_packet("QC01"); // current thread
                } else {
                    send_packet(""); // unknown q -> empty reply
                }
            }
            b'H' => send_packet("OK"), // set thread/process
            b'C' => send_packet("OK"),
            b'D' => send_packet("OK"), // detach
            b'k' => send_packet("OK"), // kill
            b'T' => send_packet("OK"), // thread alive
            b'v' => send_packet(""), // vCont etc: best-effort
            _ => send_packet(""),
        }
    }
}

// ---- DR0-DR3 硬件断点 ----
const DR_COUNT: usize = 4;
static mut HW_SLOTS: [Option<u64>; DR_COUNT] = [None, None, None, None];

unsafe fn read_dr(reg: u32) -> u64 {
    let v: u64;
    match reg {
        0 => core::arch::asm!("mov {}, dr0", out(reg) v),
        1 => core::arch::asm!("mov {}, dr1", out(reg) v),
        2 => core::arch::asm!("mov {}, dr2", out(reg) v),
        3 => core::arch::asm!("mov {}, dr3", out(reg) v),
        7 => core::arch::asm!("mov {}, dr7", out(reg) v),
        _ => core::arch::asm!("mov {}, dr0", out(reg) v),
    }
    v
}
unsafe fn write_dr(reg: u32, val: u64) {
    match reg {
        0 => core::arch::asm!("mov dr0, {}", in(reg) val),
        1 => core::arch::asm!("mov dr1, {}", in(reg) val),
        2 => core::arch::asm!("mov dr2, {}", in(reg) val),
        3 => core::arch::asm!("mov dr3, {}", in(reg) val),
        7 => core::arch::asm!("mov dr7, {}", in(reg) val),
        _ => core::arch::asm!("mov dr0, {}", in(reg) val),
    }
}

fn hw_break(set: bool, addr: u64) {
    unsafe {
        if set {
            // 找空槽或替换
            let mut slot = DR_COUNT;
            for i in 0..DR_COUNT {
                if HW_SLOTS[i] == Some(addr) { return; }
                if HW_SLOTS[i].is_none() { slot = i; break; }
            }
            if slot == DR_COUNT { slot = 0; } // 满了复用
            HW_SLOTS[slot] = Some(addr);
            write_dr(slot as u32, addr);
            // DR7: 本地启用对应槽位，执行断点（len=0, rw=0）
            let mut dr7 = read_dr(7);
            dr7 |= 1u64 << (slot * 2);      // L0-L3 本地启用
            dr7 &= !(0xFu64 << (16 + slot * 4)); // rw=00 (execute), len=00
            write_dr(7, dr7);
        } else {
            for i in 0..DR_COUNT {
                if HW_SLOTS[i] == Some(addr) {
                    HW_SLOTS[i] = None;
                    write_dr(i as u32, 0);
                    let mut dr7 = read_dr(7);
                    dr7 &= !(1u64 << (i * 2)); // 清本地启用
                    write_dr(7, dr7);
                }
            }
        }
    }
}

// ---- RSP 包收发 ----
fn recv_packet() -> Option<String> {
    let mut buf = Vec::new();
    let mut in_pkt = false;
    loop {
        let b = gdb_io::recv_byte();
        match b {
            b'$' => { buf.clear(); in_pkt = true; }
            b'#' if in_pkt => {
                let _c1 = gdb_io::recv_byte();
                let _c2 = gdb_io::recv_byte();
                gdb_io::send_byte(b'+');
                return Some(String::from_utf8_lossy(&buf).into_owned());
            }
            _ if in_pkt => buf.push(b),
            _ => {}
        }
    }
}

fn send_packet(data: &str) {
    let bytes = data.as_bytes();
    let mut sum: u8 = 0;
    gdb_io::send_byte(b'$');
    for &b in bytes {
        gdb_io::send_byte(b);
        sum = sum.wrapping_add(b);
    }
    gdb_io::send_byte(b'#');
    gdb_io::send_byte(hex((sum >> 4) as u8));
    gdb_io::send_byte(hex((sum & 0xF) as u8));
    let _ = gdb_io::try_recv();
}

fn hex(nib: u8) -> u8 {
    match nib { 0..=9 => b'0' + nib, 10..=15 => b'a' + nib - 10, _ => b'?' }
}

// ---- 寄存器序列化 ----
fn regs_to_hex(f: &TrapFrame) -> String {
    let mut s = String::new();
    push_u64(&mut s, f.rax);
    push_u64(&mut s, f.rbx);
    push_u64(&mut s, f.rcx);
    push_u64(&mut s, f.rdx);
    push_u64(&mut s, f.rsi);
    push_u64(&mut s, f.rdi);
    push_u64(&mut s, f.rbp);
    push_u64(&mut s, f.rsp);
    push_u64(&mut s, f.r8);
    push_u64(&mut s, f.r9);
    push_u64(&mut s, f.r10);
    push_u64(&mut s, f.r11);
    push_u64(&mut s, f.r12);
    push_u64(&mut s, f.r13);
    push_u64(&mut s, f.r14);
    push_u64(&mut s, f.r15);
    push_u64(&mut s, f.rip);
    push_u64(&mut s, f.rflags);
    push_u64(&mut s, f.cs);
    push_u64(&mut s, f.ss);
    s
}

fn regs_from_hex(data: &str, f: &mut TrapFrame) {
    let b = data.as_bytes();
    if b.len() < 20 * 16 { return; }
    if let Some(v) = parse_u64_hex(&b[0..16]) { f.rax = v; }
    if let Some(v) = parse_u64_hex(&b[16..32]) { f.rbx = v; }
    if let Some(v) = parse_u64_hex(&b[32..48]) { f.rcx = v; }
    if let Some(v) = parse_u64_hex(&b[48..64]) { f.rdx = v; }
    if let Some(v) = parse_u64_hex(&b[64..80]) { f.rsi = v; }
    if let Some(v) = parse_u64_hex(&b[80..96]) { f.rdi = v; }
    if let Some(v) = parse_u64_hex(&b[96..112]) { f.rbp = v; }
    if let Some(v) = parse_u64_hex(&b[112..128]) { f.rsp = v; }
    if let Some(v) = parse_u64_hex(&b[128..144]) { f.r8 = v; }
    if let Some(v) = parse_u64_hex(&b[144..160]) { f.r9 = v; }
    if let Some(v) = parse_u64_hex(&b[160..176]) { f.r10 = v; }
    if let Some(v) = parse_u64_hex(&b[176..192]) { f.r11 = v; }
    if let Some(v) = parse_u64_hex(&b[192..208]) { f.r12 = v; }
    if let Some(v) = parse_u64_hex(&b[208..224]) { f.r13 = v; }
    if let Some(v) = parse_u64_hex(&b[224..240]) { f.r14 = v; }
    if let Some(v) = parse_u64_hex(&b[240..256]) { f.r15 = v; }
    if let Some(v) = parse_u64_hex(&b[256..272]) { f.rip = v; }
    if let Some(v) = parse_u64_hex(&b[272..288]) { f.rflags = v; }
    if let Some(v) = parse_u64_hex(&b[288..304]) { f.cs = v; }
    if let Some(v) = parse_u64_hex(&b[304..320]) { f.ss = v; }
}

fn push_u64(s: &mut String, v: u64) {
    for i in (0..8).rev() {
        let b = (v >> (i * 8)) as u8;
        s.push(hex((b >> 4) as u8) as char);
        s.push(hex((b & 0xF) as u8) as char);
    }
}

fn parse_u64_hex(s: &[u8]) -> Option<u64> {
    if s.len() < 16 { return None; }
    let mut v: u64 = 0;
    for i in 0..16 {
        let c = s[i];
        let n = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | n as u64;
    }
    Some(v)
}

// ---- 命令解析 ----
fn parse_m(data: &str) -> Option<(u64, usize)> {
    let parts: Vec<&str> = data.split(',').collect();
    if parts.len() != 2 { return None; }
    let addr = u64::from_str_radix(parts[0], 16).ok()?;
    let len = usize::from_str_radix(parts[1], 16).ok()?;
    Some((addr, len))
}

fn parse_M(data: &str) -> Option<(u64, usize, Vec<u8>)> {
    let parts: Vec<&str> = data.splitn(2, ':').collect();
    if parts.len() != 2 { return None; }
    let head: Vec<&str> = parts[0].split(',').collect();
    if head.len() != 2 { return None; }
    let addr = u64::from_str_radix(head[0], 16).ok()?;
    let len = usize::from_str_radix(head[1], 16).ok()?;
    let hexdata = parts[1];
    if hexdata.len() != len * 2 { return None; }
    let mut bytes = Vec::new();
    for i in 0..len {
        let b = u8::from_str_radix(&hexdata[i*2..i*2+2], 16).ok()?;
        bytes.push(b);
    }
    Some((addr, len, bytes))
}

fn parse_Z_kind(data: &str) -> Option<u64> {
    let parts: Vec<&str> = data.split(',').collect();
    if parts.is_empty() { return None; }
    u64::from_str_radix(parts[0], 16).ok()
}
fn parse_Z_addr(data: &str) -> Option<u64> {
    let parts: Vec<&str> = data.split(',').collect();
    if parts.len() < 2 { return None; }
    u64::from_str_radix(parts[1], 16).ok()
}

// ---- 内存读写 ----
fn send_mem(addr: u64, len: usize) {
    let mut s = String::new();
    let ptr = addr as *const u8;
    for i in 0..len {
        let b = unsafe { core::ptr::read_volatile(ptr.add(i)) };
        s.push(hex((b >> 4) as u8) as char);
        s.push(hex((b & 0xF) as u8) as char);
    }
    send_packet(&s);
}

fn write_mem(addr: u64, len: usize, data: &[u8]) {
    let ptr = addr as *mut u8;
    for i in 0..len {
        unsafe { core::ptr::write_volatile(ptr.add(i), data[i]) };
    }
}
