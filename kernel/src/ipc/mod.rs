//! IPC subsystem facade.
//!
//! Object implementations keep their established crate-level compatibility
//! paths (`ipc_port`, `ipc_signal`, …), while this module is the canonical
//! organisation and boot-time initialization boundary.

pub use crate::ipc_namespace as namespace;
pub use crate::ipc_port as port;
pub use crate::ipc_fifo as fifo;
pub use crate::ipc_shm as shm;
pub use crate::ipc_signal as signal;
pub use crate::timerfd as timerfd;

/// Reset every IPC object table as one boot-time operation.
pub fn init() {
    port::init();
    shm::init();
    signal::init();
    namespace::init();
}
