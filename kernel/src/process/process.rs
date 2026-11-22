//! Process subsystem facade. Details are split by state, table lifecycle, and threads.

#[path = "process_table.rs"]
mod table;
#[path = "process_threads.rs"]
mod threads;
#[path = "process_types.rs"]
mod types;

pub use table::{
    discard, drain_kstack_graveyard, exit, for_each_process, init, procs_held_here,
    reclaim_retired_kstacks, reap, retire_kstack, slot_of, snapshot_for_audit, spawn, table_locked,
    try_for_each_process, try_with_process, try_with_slot, try_with_table, try_with_thread,
    with_process, with_slot, with_table, with_thread, AuditProc, MAX_PROC_SLOTS, TRACED_PROCS,
};
pub use threads::{alive, list};
pub use types::*;
