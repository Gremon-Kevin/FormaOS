//! Interrupt subsystem facade.

#[path = "idt_entry.rs"]
mod entry;
#[path = "idt_setup.rs"]
mod setup;
#[path = "idt_traps.rs"]
mod traps;

pub use entry::code_ptr_valid;
pub use entry::{TrapFrame, EPI_STAGE, LAST_TRAP_INT, LAST_TRAP_RIP};
pub use setup::{init, init_syscall, load_on_ap, InterruptFrame};
pub use traps::serial_raw_hex_line;
pub use traps::{serial_hex_line, serial_hex_value, serial_line, serial_smp_line, serial_smp_tick, serial_text, serial_write};

#[unsafe(no_mangle)]
pub static mut G_PF_ERROR: u64 = 0;

pub fn pf_error_code() -> u64 {
    unsafe { G_PF_ERROR }
}
