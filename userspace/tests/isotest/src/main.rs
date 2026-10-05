#![feature(restricted_std)]


const KERN_LOW: usize = 0x0010_0000;
const KERN_HIGH: u64 = 0xFFFF_8000_0010_0000;

fn main() {
    let high = std::env::args().nth(1).as_deref() == Some("high");
    if high {
        println!("isotest: try high @0xffff800000100000");
        let v = unsafe { core::ptr::read_volatile(KERN_HIGH as *const u8) };
        println!("isotest: LEAK {}", v);
    } else {
        println!("isotest: try low @0x00100000");
        let v = unsafe { core::ptr::read_volatile(KERN_LOW as *const u8) };
        println!("isotest: LEAK {}", v);
    }
    println!("isotest: SURVIVED (isolation FAILED)");
}
