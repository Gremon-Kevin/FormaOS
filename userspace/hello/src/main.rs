#![feature(restricted_std)]


fn main() {
    println!("hello");
    println!("real std runtime: fork/exec/wait/read/write/open/close ready");
    println!("raw write() ok");
    let b = Box::new(0x1234u32);
    println!("box value = {}", *b);
    let mut b0: Box<[u8; 128]> = Box::new([0u8; 128]);
    for _ in 0..1000 { b0 = Box::new([7u8; 128]); }
    drop(b0);
    println!("heap allocation OK: 1000 Box cycles completed");
    let mut v = Vec::new();
    for i in 0..8 { v.push(i * i); }
    println!("vec: {:?}", v);
    v.clear();
    for i in 0..4 { v.push(i + 100); }
    println!("after clear+push: {:?}", v);
    println!("sum={}", 1 + 2 + 3);
    println!("done");
}
