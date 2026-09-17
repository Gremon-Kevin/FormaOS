#![no_std]
#![allow(non_upper_case_globals)]
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

// These are real Rust exports, so rustc includes every entry in the cdylib
// export version script. The fixture has 70,000 application dynsym entries
// without a correspondingly large executable mapping.
include!(concat!(env!("OUT_DIR"), "/large_symbols.rs"));
