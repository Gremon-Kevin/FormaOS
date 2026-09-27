// wnxtest — W^X after COW write-fault regression test.
//
// Regression for vmm_cow.rs:127: the multi-reference COW write-fault path
// previously wrote the new PTE as
//   `new_frame | PTE_USER | PTE_WRITABLE | PTE_PRESENT`
// which dropped PTE_NX. A non-executable data page (heap/BSS/anon mmap with
// PROT_READ|PROT_WRITE and no PROT_EXEC) silently became executable after a
// COW copy, breaking W^X. The fix preserves the original leaf flags
// (`(pte & !(PTE_COW | ADDR_MASK)) | new_frame | PTE_WRITABLE`).
//
// Test flow (all in the child after fork, so a failure cannot corrupt the
// test runner):
//   1. mmap an anonymous page PROT_READ|PROT_WRITE (no PROT_EXEC).
//   2. Populate it, then mprotect PROT_READ|PROT_WRITE to strip any eager
//      PTE_EXEC left by the allocator, guaranteeing PTE_NX is set.
//   3. fork. The child inherits the page COW (refcount 2 -> multi-ref path).
//   4. Child installs a SIGSEGV handler that _exit(0).
//   5. Child writes to the page -> COW write-fault on a non-exec page. The
//      pre-fix bug dropped PTE_NX here; the fix preserves it.
//   6. Child calls the page as a function. The page begins with 0xC3 (RET).
//      - Fixed (NX held): fetch faults -> SIGSEGV -> handler -> _exit(0).
//      - Buggy  (NX dropped): RET executes and returns -> _exit(1).
//   7. Parent waits for the child; exit code 0 = PASS, 1 = FAIL.

#![feature(restricted_std)]

use core::sync::atomic::{AtomicI32, Ordering};

static SEGV_CAUGHT: AtomicI32 = AtomicI32::new(0);

// FormaOS requires a per-process sigreturn trampoline. The kernel jumps to
// the registered restorer to return from a signal handler; without it, no
// signal is ever delivered. We reuse the sigtest trampoline shape.
core::arch::global_asm!(
    ".global __forma_sigreturn_wnx",
    ".type __forma_sigreturn_wnx,@function",
    "__forma_sigreturn_wnx:",
    "mov rax, 119",
    "syscall",
    "ud2",
);
unsafe extern "C" { fn __forma_sigreturn_wnx(); }

extern "C" fn on_sigsegv(_sig: i32) {
    // Reached only when executing the data page faulted. This is the PASS
    // path: PTE_NX survived the COW copy. _exit is async-signal-safe.
    SEGV_CAUGHT.store(11, Ordering::SeqCst);
    unsafe { libc::_exit(0); }
}

fn main() {
    println!("== wnxtest: W^X after COW write-fault ==");

    let page_size = 4096usize;

    // 1. Anonymous page, READ|WRITE, explicitly no EXEC.
    let p = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            page_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if p == libc::MAP_FAILED {
        println!("FATAL: mmap returned MAP_FAILED");
        unsafe { libc::exit(2); }
    }

    // 2. Populate the page (force lazy allocation if the range was reserved),
    //    then mprotect to strip any eager PTE_EXEC. After this the leaf PTE
    //    must carry PTE_NX.
    unsafe { *(p as *mut u8) = 0xC3; }
    if unsafe { libc::mprotect(p, page_size, libc::PROT_READ | libc::PROT_WRITE) } != 0 {
        println!("FATAL: mprotect failed");
        unsafe { libc::exit(3); }
    }
    // Re-write 0xC3 in case the population path zeroed it (it should not, but
    // the test must not depend on that).
    unsafe { *(p as *mut u8) = 0xC3; }

    // 3. fork -> child inherits the page COW (parent still references it, so
    //    the child's write-fault takes the multi-reference branch of
    //    cow_fault, which is where the bug lived).
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        println!("FATAL: fork failed");
        unsafe { libc::exit(4); }
    }

    if pid == 0 {
        // ---- child ----
        // 4. Install the sigreturn restorer + SIGSEGV handler before touching
        //    the page or executing it.
        let r = unsafe {
            libsystem::forma_api::forma_sigrestorer(__forma_sigreturn_wnx as *const () as u64)
        };
        if r < 0 {
            // Without signal delivery we cannot detect the fault reliably; fall
            // through to the buggy-execute path, which will either SIGSEGV
            // (uncaught -> killed, parent sees SIGSEGV) or return (FAIL).
        }
        unsafe { libc::signal(libc::SIGSEGV, on_sigsegv as usize); }

        // 5. Write to the COW page -> multi-ref cow_fault on a non-exec page.
        //    Pre-fix: new PTE loses PTE_NX. Post-fix: PTE_NX preserved.
        unsafe { *(p as *mut u8) = 0xC3; }

        // 6. Attempt to execute the page. 0xC3 = RET near the top of a fn.
        //    Fixed: fetch faults (#PF on NX) -> SIGSEGV -> handler -> _exit(0).
        //    Buggy: RET executes and returns here -> fall through to _exit(1).
        let code: extern "C" fn() = unsafe { core::mem::transmute(p) };
        code();

        // Returning here means the data page was executable: W^X broken.
        unsafe { libc::_exit(1); }
    }

    // ---- parent ----
    let mut status: i32 = 0;
    let w = unsafe { libc::waitpid(pid, &mut status, 0) };
    if w != pid {
        println!("FAIL: waitpid returned {} (expected {})", w, pid);
        unsafe { libc::exit(5); }
    }

    // Child exit code 0 = SIGSEGV caught (NX held -> PASS).
    // Child exit code 1 = page executed (NX dropped -> FAIL).
    // Child killed by SIGSEGV with no handler reached would also mean NX held
    // (the restorer setup failed but the fetch still faulted): treat a
    // signal-terminated child as PASS for the W^X property as well.
    let exit_code = (status >> 8) & 0xFF;
    let term_sig = status & 0x7F;
    if exit_code == 0 || term_sig == libc::SIGSEGV {
        println!("A {}: non-exec page stayed non-executable after COW write-fault",
            "PASS");
        println!("   (child status={:#x}, exit={} termsig={})", status, exit_code, term_sig);
    } else {
        println!("A {}: non-exec page became executable after COW fault (PTE_NX dropped)",
            "FAIL");
        println!("   (child status={:#x}, exit={} termsig={})", status, exit_code, term_sig);
        println!("== wnxtest done ==");
        unsafe { libc::exit(1); }
    }

    // Sanity: the page must also still be writable to the parent (its own COW
    // resolution must not have corrupted the parent mapping).
    unsafe { *(p as *mut u8) = 0x90; } // NOP
    let byte = unsafe { *(p as *const u8) };
    if byte == 0x90 {
        println!("B {}: parent mapping intact after child COW", "PASS");
    } else {
        println!("B {}: parent mapping corrupted (byte={:#x})", "FAIL", byte);
        println!("== wnxtest done ==");
        unsafe { libc::exit(1); }
    }

    println!("== wnxtest done ==");
}
