#![feature(restricted_std)]


// ===== devlist：设备表查询工具（devmgr M2 验证入口） =====
//
// 直接调 sys_devmgr_devlist(351) 枚举内核设备表并打印
// （name / class / state / kind），供串口验证 devmgr 骨架。
use libc;
// put_str 统一来自 libsystem::util(2026-10-21 去重)。
use libsystem::util::put_str;

fn devmgr_devlist(buf: u64, max: u32) -> i64 {
    unsafe { libsystem::api::devlist(buf as *mut u8, max as usize) }
}

const DEV_NAME_LEN: usize = 24;
const DEV_REC_SIZE: usize = 44; // name[24] + class u32 + state u32 + kernel u32 + active u32 + slot u32
const MAX_DEVICES: usize = 16;

fn put_name(name: &[u8]) {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    let _ = unsafe { libc::write(1 as i32, (&name[..end]).as_ptr() as *const libc::c_void, (&name[..end]).len() as usize) };
}

fn class_name(class: u32) -> &'static str {
    match class {
        0 => "console",
        1 => "keyboard",
        2 => "block",
        3 => "display",
        4 => "timer",
        5 => "network",
        6 => "audio",
        _ => "unknown",
    }
}
fn state_name(state: u32) -> &'static str {
    match state {
        0 => "present",
        1 => "bound",
        2 => "ready",
        3 => "faulted",
        _ => "unknown",
    }
}

fn main() {
    let mut hdr = [0u8; 4];
    let n = devmgr_devlist(hdr.as_mut_ptr() as u64, 0);
    if n < 0 {
        put_str("[devlist] devlist syscall failed err=");
        let e = (-n) as u64;
        let mut buf = [0u8; 20];
        let mut i = 19;
        let mut v = e;
        while v > 0 {
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
            i -= 1;
        }
        let _ = unsafe { libc::write(1 as i32, (&buf[i + 1..]).as_ptr() as *const libc::c_void, (&buf[i + 1..]).len() as usize) };
        put_str("\n");
        return;
    }
    let count = u32::from_le_bytes(hdr) as usize;
    if count == 0 {
        put_str("[devlist] no devices\n");
        return;
    }
    let mut buf = [0u8; 4 + MAX_DEVICES * DEV_REC_SIZE];
    let got = devmgr_devlist(buf.as_mut_ptr() as u64, MAX_DEVICES as u32);
    if got < 0 {
        put_str("[devlist] devlist read failed\n");
        return;
    }
    put_str("device          class     state     kind\n");
    for i in 0..count.min(MAX_DEVICES) {
        // 内核把 u32 count 写入 buf[0..4]，记录从 buf[4..] 开始。
        let rec = &buf[4 + i * DEV_REC_SIZE..4 + i * DEV_REC_SIZE + DEV_REC_SIZE];
        let name = &rec[..DEV_NAME_LEN];
        let class = u32::from_le_bytes([rec[24], rec[25], rec[26], rec[27]]);
        let state = u32::from_le_bytes([rec[28], rec[29], rec[30], rec[31]]);
        let kernel = u32::from_le_bytes([rec[32], rec[33], rec[34], rec[35]]);
        put_name(name);
        for _ in 0..DEV_NAME_LEN - name.iter().position(|&b| b == 0).unwrap_or(name.len()) {
            put_str(" ");
        }
        put_str(class_name(class));
        // 对齐
        let cl = class_name(class).len();
        for _ in cl..10 {
            put_str(" ");
        }
        put_str(state_name(state));
        let sl = state_name(state).len();
        for _ in sl..10 {
            put_str(" ");
        }
        put_str(if kernel != 0 { "kernel\n" } else { "user\n" });
    }
}
