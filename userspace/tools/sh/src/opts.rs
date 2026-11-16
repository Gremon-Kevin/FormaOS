// shell 选项(会话内)。默认全关,避免改变既有行为。
use core::sync::atomic::{AtomicBool, Ordering};

static PIPE_FAIL: AtomicBool = AtomicBool::new(false);
static ERREXIT: AtomicBool = AtomicBool::new(false);
static XTRACE: AtomicBool = AtomicBool::new(false);
static NOCLOBBER: AtomicBool = AtomicBool::new(false);

pub(crate) fn pipefail() -> bool {
    PIPE_FAIL.load(Ordering::Relaxed)
}
pub(crate) fn set_pipefail(v: bool) {
    PIPE_FAIL.store(v, Ordering::Relaxed);
}
pub(crate) fn errexit() -> bool {
    ERREXIT.load(Ordering::Relaxed)
}
pub(crate) fn set_errexit(v: bool) {
    ERREXIT.store(v, Ordering::Relaxed);
}
pub(crate) fn xtrace() -> bool {
    XTRACE.load(Ordering::Relaxed)
}
pub(crate) fn set_xtrace(v: bool) {
    XTRACE.store(v, Ordering::Relaxed);
}
pub(crate) fn noclobber() -> bool {
    NOCLOBBER.load(Ordering::Relaxed)
}
pub(crate) fn set_noclobber(v: bool) {
    NOCLOBBER.store(v, Ordering::Relaxed);
}
