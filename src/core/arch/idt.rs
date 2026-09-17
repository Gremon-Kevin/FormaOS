//! Interrupt subsystem facade.

#[path = "idt_entry.rs"]
mod entry;
#[path = "idt_setup.rs"]
mod setup;
#[path = "idt_traps.rs"]
mod traps;

pub use entry::TrapFrame;
pub use setup::{init, init_syscall, load_on_ap, pic_eoi, InterruptFrame};
pub use traps::{serial_hex_line, serial_line, serial_smp_line, serial_smp_tick, serial_write};
