//! Process subsystem facade. Details are split by state, table lifecycle, and threads.

#[path = "process_table.rs"]
mod table;
#[path = "process_threads.rs"]
mod threads;
#[path = "process_types.rs"]
mod types;

pub use table::{
    discard, drain_kstack_graveyard, exit, init, procs_held_here, reclaim_retired_kstacks, reap,
    retire_kstack, snapshot_for_audit, spawn, table_locked, try_with_table, with_table, AuditProc,
    TRACED_PROCS,
};
pub use threads::{alive, find, list};
pub use types::*;
