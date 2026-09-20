#![no_std]
extern crate std;
pub fn f() -> usize {
    std::io::stdout().flush().is_ok() as usize
}
