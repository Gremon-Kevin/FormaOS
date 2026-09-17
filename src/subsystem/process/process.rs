//! Process subsystem facade. Details are split by state, table lifecycle, and threads.

#[path = "process_table.rs"]
mod table;
#[path = "process_threads.rs"]
mod threads;
#[path = "process_types.rs"]
mod types;

pub use table::{discard, exit, init, reap, spawn, table_locked, try_with_table, with_table};
pub use threads::{alive, count, exit_thread, find, list, set_state, spawn_thread};
pub use types::*;
