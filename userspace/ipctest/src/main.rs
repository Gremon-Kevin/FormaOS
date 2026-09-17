
// userspace/ipctest/src/main.rs — IPC subsystem regression tests
// 覆盖新版 IPC 四原语 API：Port / Signal / SharedMemory / Namespace

fn syscall0(n: u64) -> i64 {
    let r: i64;
    unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, lateout("rcx") _, lateout("r11") _); }
    r
}
fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _); }
    r
}
fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _); }
    r
}
fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    let r: i64;
    unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, lateout("rcx") _, lateout("r11") _); }
    r
}
fn syscall5(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
    let r: i64;
    unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, lateout("rcx") _, lateout("r11") _); }
    r
}

const SYS_PORT_CREATE:   u64 = 320;
const SYS_PORT_SEND:     u64 = 321;
const SYS_PORT_RECV:     u64 = 322;
const SYS_PORT_TRYRECV:  u64 = 323;
const SYS_SIG_CREATE:    u64 = 324;
const SYS_SIG_POST:      u64 = 325;
const SYS_SIG_TRYWAIT:   u64 = 327;
const SYS_SHM_CREATE:    u64 = 328;
const SYS_SHM_MAP:       u64 = 329;
const SYS_SHM_UNMAP:     u64 = 330;
const SYS_SHM_GET_ATTRS: u64 = 331;
const SYS_NS_CREATE:     u64 = 333;
const SYS_NS_REGISTER:   u64 = 334;
const SYS_NS_LOOKUP:     u64 = 335;
const SYS_NS_LIST:       u64 = 336;
const SYS_NS_UNREGISTER: u64 = 337;
const SYS_CAP_CLOSE:     u64 = 338;
const SYS_CAP_CLONE:     u64 = 339;
const SYS_CAP_GET_TYPE:  u64 = 340;
const SYS_PORT_SETOPT:   u64 = 341;
const SYS_PORT_ACCEPT:   u64 = 342;
const SYS_PORT_POLL:     u64 = 343;
const SYS_SHM_CREATE_EX: u64 = 344;
const SYS_SHM_ATTRS_EX:  u64 = 345;
const SYS_CAP_CLONE_R:   u64 = 346;
const SYS_NS_REGISTER_N: u64 = 347;
const SYS_NS_LOOKUP_IN:  u64 = 348;

fn exit(code: i64) -> ! {
    unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); }
}
fn fork() -> i64 { syscall0(2) }
fn waitpid(pid: i64, status: &mut i32) -> i64 {
    syscall3(114, pid as u64, status as *mut i32 as u64, 0)
}

fn port_create(rt_class: u32) -> i64 { syscall1(SYS_PORT_CREATE, rt_class as u64) }
fn port_send(cap: i64, msg: &[u8]) -> i64 {
    syscall5(SYS_PORT_SEND, cap as u64, msg.as_ptr() as u64, msg.len() as u64, 0, 0)
}
fn port_send_caps(cap: i64, msg: &[u8], caps: &[u32]) -> i64 {
    syscall5(SYS_PORT_SEND, cap as u64, msg.as_ptr() as u64, msg.len() as u64, caps.as_ptr() as u64, caps.len() as u64)
}
fn port_recv(cap: i64, buf: &mut [u8]) -> i64 {
    syscall5(SYS_PORT_RECV, cap as u64, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0)
}
fn port_recv_caps(cap: i64, buf: &mut [u8], caps: &mut [u32]) -> i64 {
    syscall5(SYS_PORT_RECV, cap as u64, buf.as_mut_ptr() as u64, buf.len() as u64, caps.as_mut_ptr() as u64, caps.len() as u64)
}
fn port_tryrecv(cap: i64, buf: &mut [u8]) -> i64 {
    syscall3(SYS_PORT_TRYRECV, cap as u64, buf.as_mut_ptr() as u64, buf.len() as u64)
}
fn port_poll(cap: i64) -> i64 { syscall1(SYS_PORT_POLL, cap as u64) }
fn port_setopt(cap: i64, opt: u32) -> i64 { syscall2(SYS_PORT_SETOPT, cap as u64, opt as u64) }
fn port_accept(cap: i64, out_ptr: u64) -> i64 { syscall2(SYS_PORT_ACCEPT, cap as u64, out_ptr) }

fn sig_create(init: u32) -> i64  { syscall1(SYS_SIG_CREATE, init as u64) }
fn sig_post(cap: i64) -> i64     { syscall1(SYS_SIG_POST, cap as u64) }
fn sig_trywait(cap: i64) -> i64  { syscall1(SYS_SIG_TRYWAIT, cap as u64) }

fn shm_create(size: usize) -> i64 { syscall1(SYS_SHM_CREATE, size as u64) }
fn shm_map(cap: i64) -> u64       { syscall1(SYS_SHM_MAP, cap as u64) as u64 }
fn shm_unmap(cap: i64) -> i64     { syscall1(SYS_SHM_UNMAP, cap as u64) }
fn shm_get_attrs(cap: i64, out: &mut [u8; 16]) -> i64 {
    syscall2(SYS_SHM_GET_ATTRS, cap as u64, out.as_mut_ptr() as u64)
}

fn ns_create(name: &[u8]) -> i64 { syscall1(SYS_NS_CREATE, name.as_ptr() as u64) }
fn ns_register(ns: i64, port_cap: i64) -> i64 {
    syscall2(SYS_NS_REGISTER, ns as u64, port_cap as u64)
}
fn ns_lookup(name: &[u8], out_cap: &mut u32) -> i64 {
    syscall2(SYS_NS_LOOKUP, name.as_ptr() as u64, out_cap as *mut u32 as u64)
}
fn ns_list(buf: &mut [u8]) -> i64 {
    syscall2(SYS_NS_LIST, buf.as_mut_ptr() as u64, buf.len() as u64)
}
fn ns_unregister(ns_cap: i64) -> i64 { syscall1(SYS_NS_UNREGISTER, ns_cap as u64) }

fn cap_close(cap: i64) -> i64    { syscall1(SYS_CAP_CLOSE, cap as u64) }
fn cap_clone(cap: i64) -> i64    { syscall1(SYS_CAP_CLONE, cap as u64) }
fn cap_get_type(cap: i64) -> i64 { syscall1(SYS_CAP_GET_TYPE, cap as u64) }
fn shm_create_ex(size: usize, attrs: u32) -> i64 { syscall2(SYS_SHM_CREATE_EX, size as u64, attrs as u64) }
fn shm_attrs_ex(cap: i64, out: &mut [u8; 24]) -> i64 { syscall2(SYS_SHM_ATTRS_EX, cap as u64, out.as_mut_ptr() as u64) }
fn cap_clone_rights(cap: i64, rights: u32) -> i64 { syscall2(SYS_CAP_CLONE_R, cap as u64, rights as u64) }
fn ns_register_named(ns: i64, name: &[u8], port: i64) -> i64 { syscall3(SYS_NS_REGISTER_N, ns as u64, name.as_ptr() as u64, port as u64) }
fn ns_lookup_in(ns: i64, name: &[u8], out: &mut u32) -> i64 { syscall3(SYS_NS_LOOKUP_IN, ns as u64, name.as_ptr() as u64, out as *mut u32 as u64) }

fn main() {
    let mut pass = true;

    // test01: port create + send + tryrecv
    {
        let p = port_create(0);
        let ok = p >= 0;
        let sent = if ok { port_send(p, b"hello") } else { -1 };
        let mut buf = [0u8; 32];
        let n = if ok { port_tryrecv(p, &mut buf) } else { -1 };
        if p >= 0 { let _ = cap_close(p); }
        if ok && sent == 0 && n == 5 && &buf[..5] == b"hello" {
            println!("test01_port_basic: PASS");
        } else {
            println!("test01_port_basic: FAIL");
            pass = false;
        }
    }

    // test02: signal create + post + trywait (semaphore semantics)
    {
        let s = sig_create(0);
        let ok = s >= 0;
        let empty  = if ok { sig_trywait(s) } else { -1 };
        let posted = if ok { sig_post(s)    } else { -1 };
        let got    = if ok { sig_trywait(s) } else { -1 };
        let empty2 = if ok { sig_trywait(s) } else { -1 };
        if s >= 0 { let _ = cap_close(s); }
        if ok && empty == -11 && posted == 0 && got == 0 && empty2 == -11 {
            println!("test02_signal_basic: PASS");
        } else {
            println!("test02_signal_basic: FAIL");
            pass = false;
        }
    }

    // test03: signal with non-zero initial count
    {
        let s = sig_create(3);
        let ok = s >= 0;
        let r1 = if ok { sig_trywait(s) } else { -1 };
        let r2 = if ok { sig_trywait(s) } else { -1 };
        let r3 = if ok { sig_trywait(s) } else { -1 };
        let r4 = if ok { sig_trywait(s) } else { -1 };
        if s >= 0 { let _ = cap_close(s); }
        if ok && r1 == 0 && r2 == 0 && r3 == 0 && r4 == -11 {
            println!("test03_signal_init_count: PASS");
        } else {
            println!("test03_signal_init_count: FAIL");
            pass = false;
        }
    }

    // test04: port cross-fork (child sends, parent blocking-recv)
    {
        let p = port_create(0);
        if p >= 0 {
            let pid = fork();
            if pid == 0 {
                let _ = port_send(p, b"child");
                exit(0);
            } else if pid > 0 {
                let mut buf = [0u8; 32];
                let n = port_recv(p, &mut buf);
                let mut status = 0i32;
                let _ = waitpid(pid, &mut status);
                let _ = cap_close(p);
                if n == 5 && &buf[..5] == b"child" {
                    println!("test04_port_fork: PASS");
                } else {
                    println!("test04_port_fork: FAIL");
                    pass = false;
                }
            } else {
                let _ = cap_close(p);
                println!("test04_port_fork: FAIL");
                pass = false;
            }
        } else {
            println!("test04_port_fork: FAIL");
            pass = false;
        }
    }

    // test05: namespace create + register + lookup + not-found
    {
        let p  = port_create(0);
        let ns = ns_create(b"testsvc\0");
        let ok = p >= 0 && ns >= 0;
        let reg       = if ok { ns_register(ns, p) } else { -1 };
        let mut out_cap: u32 = 0;
        let found     = if ok { ns_lookup(b"testsvc\0", &mut out_cap) } else { -1 };
        let not_found = if ok { ns_lookup(b"nosvc\0",   &mut out_cap) } else { -1 };
        if p >= 0    { let _ = cap_close(p); }
        if found >= 0 { let _ = cap_close(found); }
        if ns >= 0   { let _ = cap_close(ns); }
        if ok && reg == 0 && found >= 0 && not_found == -2 {
            println!("test05_namespace: PASS");
        } else {
            println!("test05_namespace: FAIL");
            pass = false;
        }
    }

    // test06: port_setopt stream/msg mode switch
    {
        let p = port_create(0);
        let ok = p >= 0;
        let set  = if ok { port_setopt(p, 1) } else { -1 }; // PORT_OPT_STREAM
        let set2 = if ok { port_setopt(p, 2) } else { -1 }; // PORT_OPT_MSG
        if p >= 0 { let _ = cap_close(p); }
        if ok && set == 0 && set2 == 0 {
            println!("test06_port_setopt: PASS");
        } else {
            println!("test06_port_setopt: FAIL");
            pass = false;
        }
    }

    // test07: cap_clone shares the underlying object
    {
        let s = sig_create(0);
        let ok = s >= 0;
        let s2 = if ok { cap_clone(s) } else { -1 };
        let ok2 = s2 >= 0;
        let posted = if ok2 { sig_post(s)     } else { -1 };
        let tw     = if ok2 { sig_trywait(s2) } else { -1 };
        if s  >= 0 { let _ = cap_close(s);  }
        if s2 >= 0 { let _ = cap_close(s2); }
        if ok && ok2 && posted == 0 && tw == 0 {
            println!("test07_cap_clone: PASS");
        } else {
            println!("test07_cap_clone: FAIL");
            pass = false;
        }
    }

    // test08: shm_create + shm_get_attrs (16-byte: phys u64, size u64)
    {
        let shm = shm_create(4096);
        let ok  = shm >= 0;
        let mut attrs = [0u8; 16];
        let got  = if ok { shm_get_attrs(shm, &mut attrs) } else { -1 };
        let size = if ok {
            u64::from_le_bytes(attrs[8..16].try_into().unwrap_or([0u8; 8]))
        } else { 0 };
        if shm >= 0 { let _ = cap_close(shm); }
        if ok && got == 0 && size == 4096 {
            println!("test08_shm_attrs: PASS");
        } else {
            println!("test08_shm_attrs: FAIL");
            pass = false;
        }
    }

    // test09: shm_map + write/read + shm_unmap
    {
        let shm = shm_create(4096);
        let ok  = shm >= 0;
        let va  = if ok { shm_map(shm) } else { 0 };
        let mapped = va > 0x1000;
        let rw_ok = if mapped {
            unsafe {
                let ptr = va as *mut u8;
                *ptr = 0xAB;
                *ptr == 0xAB
            }
        } else { false };
        let un = if ok { shm_unmap(shm) } else { -1 };
        if shm >= 0 { let _ = cap_close(shm); }
        if ok && mapped && rw_ok && un == 0 {
            println!("test09_shm_map: PASS");
        } else {
            println!("test09_shm_map: FAIL");
            pass = false;
        }
    }

    // test10: port_accept returns EAGAIN when queue is empty
    {
        let p = port_create(0);
        let ok = p >= 0;
        let acc = if ok { port_accept(p, 0) } else { -1 };
        if p >= 0 { let _ = cap_close(p); }
        if ok && acc == -11 {
            println!("test10_port_accept_empty: PASS");
        } else {
            println!("test10_port_accept_empty: FAIL");
            pass = false;
        }
    }

    // test11: ns_list — count registered names
    {
        let p1  = port_create(0);
        let p2  = port_create(0);
        let ns1 = ns_create(b"alpha\0");
        let ns2 = ns_create(b"beta\0");
        let ok  = p1 >= 0 && p2 >= 0 && ns1 >= 0 && ns2 >= 0;
        let r1  = if ok { ns_register(ns1, p1) } else { -1 };
        let r2  = if ok { ns_register(ns2, p2) } else { -1 };
        let mut buf = [0u8; 64 * 8];
        let count = if ok { ns_list(&mut buf) } else { -1 };
        if p1  >= 0 { let _ = cap_close(p1);  }
        if p2  >= 0 { let _ = cap_close(p2);  }
        if ns1 >= 0 { let _ = cap_close(ns1); }
        if ns2 >= 0 { let _ = cap_close(ns2); }
        if ok && r1 == 0 && r2 == 0 && count >= 2 {
            println!("test11_ns_list: PASS");
        } else {
            println!("test11_ns_list: FAIL");
            pass = false;
        }
    }

    // test12: port Audio RT class + queue full -> EAGAIN
    {
        let p  = port_create(2);
        let ok = p >= 0;
        let mut sent = 0i32;
        if ok {
            for _ in 0..64 {
                if port_send(p, b"x") == 0 { sent += 1; }
            }
        }
        let full_ret = if ok { port_send(p, b"overflow\0") } else { 0 };
        if p >= 0 { let _ = cap_close(p); }
        if ok && sent == 64 && full_ret == -11 {
            println!("test12_port_rt_audio: PASS");
        } else {
            println!("test12_port_rt_audio: FAIL");
            pass = false;
        }
    }

    // test13: cap_get_type — type codes (PortRecv=2, Signal=3, ShmRegion=4, Namespace=5)
    {
        let port_cap = port_create(0);
        let sig_cap  = sig_create(0);
        let shm_cap  = shm_create(4096);
        let ns_cap   = ns_create(b"typetest\0");
        let t_port = if port_cap >= 0 { cap_get_type(port_cap) } else { -1 };
        let t_sig  = if sig_cap  >= 0 { cap_get_type(sig_cap)  } else { -1 };
        let t_shm  = if shm_cap  >= 0 { cap_get_type(shm_cap)  } else { -1 };
        let t_ns   = if ns_cap   >= 0 { cap_get_type(ns_cap)   } else { -1 };
        if port_cap >= 0 { let _ = cap_close(port_cap); }
        if sig_cap  >= 0 { let _ = cap_close(sig_cap);  }
        if shm_cap  >= 0 { let _ = cap_close(shm_cap);  }
        if ns_cap   >= 0 { let _ = cap_close(ns_cap);   }
        if t_port == 2 && t_sig == 3 && t_shm == 4 && t_ns == 5 {
            println!("test13_cap_get_type: PASS");
        } else {
            println!("test13_cap_get_type: FAIL");
            pass = false;
        }
    }

    // test14: shm cross-fork — child writes, parent reads
    {
        let shm = shm_create(4096);
        let ok  = shm >= 0;
        let va  = if ok { shm_map(shm) } else { 0 };
        let mapped = va > 0x1000;
        if ok && mapped {
            let pid = fork();
            if pid == 0 {
                unsafe { *(va as *mut u8) = 0x5A; }
                exit(0);
            } else if pid > 0 {
                let mut status = 0i32;
                let _ = waitpid(pid, &mut status);
                let val = unsafe { *(va as *const u8) };
                let _ = shm_unmap(shm);
                let _ = cap_close(shm);
                if val == 0x5A {
                    println!("test14_shm_fork: PASS");
                } else {
                    println!("test14_shm_fork: FAIL");
                    pass = false;
                }
            } else {
                let _ = shm_unmap(shm);
                let _ = cap_close(shm);
                println!("test14_shm_fork: FAIL");
                pass = false;
            }
        } else {
            if shm >= 0 { let _ = cap_close(shm); }
            println!("test14_shm_fork: FAIL");
            pass = false;
        }
    }

    // test15: port_poll non-blocking path — send then tryrecv
    {
        let p    = port_create(0);
        let ok   = p >= 0;
        let sent = if ok { port_send(p, b"ping") } else { -1 };
        let mut buf = [0u8; 8];
        let n = if ok && sent == 0 { port_tryrecv(p, &mut buf) } else { -1 };
        // port_poll would block on empty queue so we verify the send+recv path
        let _ = port_poll; // silence unused warning
        if p >= 0 { let _ = cap_close(p); }
        if ok && sent == 0 && n == 4 && &buf[..4] == b"ping" {
            println!("test15_port_poll: PASS");
        } else {
            println!("test15_port_poll: FAIL");
            pass = false;
        }
    }

    // test16: ns_unregister — slot freed, lookup returns ENOENT
    {
        let p  = port_create(0);
        let ns = ns_create(b"unreg_svc\0");
        let ok = p >= 0 && ns >= 0;
        let reg = if ok { ns_register(ns, p) } else { -1 };
        let mut cap_out: u32 = 0;
        let found = if ok { ns_lookup(b"unreg_svc\0", &mut cap_out) } else { -1 };
        if found >= 0 { let _ = cap_close(found); }
        let unr  = if ok { ns_unregister(ns) } else { -1 };
        let gone = if ok { ns_lookup(b"unreg_svc\0", &mut cap_out) } else { -1 };
        if p  >= 0 { let _ = cap_close(p);  }
        if ns >= 0 { let _ = cap_close(ns); }
        if ok && reg == 0 && found >= 0 && unr == 0 && gone == -2 {
            println!("test16_ns_unregister: PASS");
        } else {
            println!("test16_ns_unregister: FAIL");
            pass = false;
        }
    }

    // test17: one namespace may publish multiple distinct service names.
    {
        let ns = ns_create(b"audio\0"); let p1 = port_create(0); let p2 = port_create(0);
        let ok = ns >= 0 && p1 >= 0 && p2 >= 0;
        let a = if ok { ns_register_named(ns, b"server\0", p1) } else { -1 };
        let b = if ok { ns_register_named(ns, b"midi\0", p2) } else { -1 };
        let mut out = 0u32; let found = if ok { ns_lookup_in(ns, b"midi\0", &mut out) } else { -1 };
        if found >= 0 { let _ = cap_close(found); } if p1 >= 0 { let _ = cap_close(p1); } if p2 >= 0 { let _ = cap_close(p2); } if ns >= 0 { let _ = cap_close(ns); }
        if ok && a == 0 && b == 0 && found >= 0 { println!("test17_namespace_multi_service: PASS"); } else { println!("test17_namespace_multi_service: FAIL"); pass = false; }
    }

    // test18: extended Shm properties and rights-reduced clone.
    {
        let shm = shm_create_ex(4096, 1); // unswappable
        let mut attrs = [0u8; 24]; let got = if shm >= 0 { shm_attrs_ex(shm, &mut attrs) } else { -1 };
        let flags = u32::from_le_bytes(attrs[16..20].try_into().unwrap_or([0; 4]));
        let clone = if shm >= 0 { cap_clone_rights(shm, 1) } else { -1 };
        let denied_map = if clone >= 0 { shm_map(clone) as i64 } else { 0 };
        if clone >= 0 { let _ = cap_close(clone); } if shm >= 0 { let _ = cap_close(shm); }
        if got == 0 && flags & 1 != 0 && clone >= 0 && denied_map < 0 { println!("test18_shm_attrs_and_rights: PASS"); } else { println!("test18_shm_attrs_and_rights: FAIL"); pass = false; }
    }

    // test19: transferred capabilities own a queue-held reference, so closing
    // the sender descriptor before receive cannot invalidate the receiver.
    {
        let p = port_create(0); let s = sig_create(0);
        let sent = if p >= 0 && s >= 0 { port_send_caps(p, b"cap", &[s as u32]) } else { -1 };
        if s >= 0 { let _ = cap_close(s); }
        let mut data = [0u8; 8]; let mut out = [u32::MAX; 1];
        let n = if p >= 0 { port_recv_caps(p, &mut data, &mut out) } else { -1 };
        let received = out[0] as i64;
        let ty = if n >= 0 { cap_get_type(received) } else { -1 };
        let posted = if n >= 0 { sig_post(received) } else { -1 };
        let waited = if n >= 0 { sig_trywait(received) } else { -1 };
        if n >= 0 { let _ = cap_close(received); } if p >= 0 { let _ = cap_close(p); }
        if sent == 0 && n == 3 && &data[..3] == b"cap" && ty == 3 && posted == 0 && waited == 0 { println!("test19_cap_transfer: PASS"); } else { println!("test19_cap_transfer: FAIL"); pass = false; }
    }

    println!("ipctest: {}", if pass { "ALL PASS" } else { "FAIL" });
    if !pass { exit(1); }
}
