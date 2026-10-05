#![feature(restricted_std)]


use std::io::{self, Write};

fn main() {
    let stack_marker = 0u8;
    // The Forma std allocator obtains this large backing region through the
    // anonymous mmap syscall, without linking the no_std dynrt runtime.
    let mapping = vec![0u8; 64 * 1024];
    let mapping_addr = mapping.as_ptr() as usize;

    println!(
        "[aslr] m={:016x} s={:016x} a={:016x}",
        main as usize,
        (&stack_marker as *const u8) as usize,
        mapping_addr,
    );
    io::stdout().flush().ok();
}
