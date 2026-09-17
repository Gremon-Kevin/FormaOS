
//! Futex ABI regression: validates the extended six-register syscall shape
//! and the WAIT_BITSET/REQUEUE command handling without requiring a timing-
//! sensitive worker thread.

fn syscall6(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            in("r8") e,
            in("r9") f,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

const SYS_FUTEX: u64 = 202;
const FUTEX_WAIT_BITSET: u64 = 9;
const FUTEX_WAKE_BITSET: u64 = 10;
const FUTEX_REQUEUE: u64 = 3;
const EAGAIN: i64 = -11;
const EINVAL: i64 = -22;

fn futex(addr: *mut i32, op: u64, val: i32, arg4: u64, addr2: *mut i32, val3: u32) -> i64 {
    syscall6(SYS_FUTEX, addr as u64, op, val as u64, arg4, addr2 as u64, val3 as u64)
}

fn main() {
    let mut pass = true;
    let mut first = 0i32;
    let mut second = 0i32;

    // Mismatch is checked before parking. This verifies WAIT_BITSET receives
    // val3 from r9 and preserves normal futex EAGAIN semantics.
    let mismatch = futex(
        &mut first,
        FUTEX_WAIT_BITSET,
        1,
        0,
        core::ptr::null_mut(),
        u32::MAX,
    );
    if mismatch == EAGAIN {
        println!("test01_futex_wait_bitset_mismatch: PASS");
    } else {
        println!("test01_futex_wait_bitset_mismatch: FAIL");
        pass = false;
    }

    // A zero bitset is invalid and must fail without parking the caller.
    let zero_mask = futex(
        &mut first,
        FUTEX_WAIT_BITSET,
        0,
        0,
        core::ptr::null_mut(),
        0,
    );
    if zero_mask == EINVAL {
        println!("test02_futex_wait_bitset_zero: PASS");
    } else {
        println!("test02_futex_wait_bitset_zero: FAIL");
        pass = false;
    }

    let wake_zero_mask = futex(
        &mut first,
        FUTEX_WAKE_BITSET,
        1,
        0,
        core::ptr::null_mut(),
        0,
    );
    if wake_zero_mask == EINVAL {
        println!("test03_futex_wake_bitset_zero: PASS");
    } else {
        println!("test03_futex_wake_bitset_zero: FAIL");
        pass = false;
    }

    // No waiter is present, so REQUEUE must return zero while accepting both
    // addresses and the nr_requeue argument in r10.
    let requeue = futex(&mut first, FUTEX_REQUEUE, 0, 1, &mut second, 0);
    if requeue == 0 {
        println!("test04_futex_requeue_empty: PASS");
    } else {
        println!("test04_futex_requeue_empty: FAIL");
        pass = false;
    }

    if pass {
        println!("futextest: ALL PASS");
    } else {
        println!("futextest: FAIL");
    }
}
