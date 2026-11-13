#![feature(restricted_std)]


const KERN_LOW: usize = 0x0010_0000;
const KERN_HIGH: u64 = 0xFFFF_8000_0010_0000;

fn main() {
    use std::io::Write;
    let high = std::env::args().nth(1).as_deref() == Some("high");
    if high {
        println!("isotest: try high @0xffff800000100000");
        // 立即 flush：本程序下一行就解引用会 #PF 的地址，进程会被内核杀死。
        // 若依赖行缓冲的自动 flush，输出可能还在用户态缓冲里就随进程消失，
        // 测试看到的是"程序确实跑了但一个字都没有"（isolation 现场）。
        let _ = std::io::stdout().flush();
        let v = unsafe { core::ptr::read_volatile(KERN_HIGH as *const u8) };
        println!("isotest: LEAK {}", v);
    } else {
        println!("isotest: try low @0x00100000");
        let _ = std::io::stdout().flush();
        let v = unsafe { core::ptr::read_volatile(KERN_LOW as *const u8) };
        println!("isotest: LEAK {}", v);
    }
    println!("isotest: SURVIVED (isolation FAILED)");
}
