#![feature(restricted_std)]


fn main() {
    match std::fs::read_to_string("/proc/process") {
        Ok(text) => print!("{}", text),
        Err(_) => println!("ps: cannot open /proc/process"),
    }
}
