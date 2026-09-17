use crate::config::{HIST_LEN, HIST_MAX};

static mut HIST_BUF: [[u8; HIST_LEN]; HIST_MAX] = [[0; HIST_LEN]; HIST_MAX];
static mut HIST_SIZES: [usize; HIST_MAX] = [0; HIST_MAX];
static mut HIST_COUNT: usize = 0;

pub(crate) fn hist_push(line: &[u8]) {
    if line.is_empty() { return; }
    let count = unsafe { HIST_COUNT };
    if count > 0 {
        let last = (count - 1) % HIST_MAX;
        let llen = unsafe { HIST_SIZES[last] };
        if llen == line.len() && unsafe { &HIST_BUF[last][..llen] } == line { return; }
    }
    let slot = count % HIST_MAX;
    let n = line.len().min(HIST_LEN);
    unsafe {
        HIST_BUF[slot][..n].copy_from_slice(&line[..n]);
        HIST_SIZES[slot] = n;
        HIST_COUNT += 1;
    }
}

pub(crate) fn hist_get(i: usize, dst: &mut [u8]) -> usize {
    let count = unsafe { HIST_COUNT };
    if i >= count || i >= HIST_MAX { return 0; }
    let slot = (count - 1 - i) % HIST_MAX;
    let len = unsafe { HIST_SIZES[slot] }.min(dst.len());
    dst[..len].copy_from_slice(unsafe { &HIST_BUF[slot][..len] });
    len
}

pub(crate) fn hist_count() -> usize { unsafe { HIST_COUNT } }
