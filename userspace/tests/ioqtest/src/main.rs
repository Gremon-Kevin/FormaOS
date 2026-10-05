// ioqtest — IOQ v2 统一提交原语验收。
// 用例:子进程批量提交 DOORBELL/SEND/RECV op,CQE 完成端口对账,
//       父进程校验消息与失败掩码。纯第一方(libc + libioq + libsystem-sys)。
use std::sync::atomic::{AtomicI32, Ordering};

static T_FD: AtomicI32 = AtomicI32::new(-1);
static C_FD: AtomicI32 = AtomicI32::new(-1);
static R_FD: AtomicI32 = AtomicI32::new(-1);

fn port_create() -> i32 {
    unsafe { libsystem::forma_api::forma_port_create(0) as i32 }
}

fn main() {
    let t = port_create();
    let c = port_create();
    let r = port_create();
    if t < 0 || c < 0 || r < 0 {
        println!("ioqtest: port_create failed");
        return;
    }
    T_FD.store(t, Ordering::Relaxed);
    C_FD.store(c, Ordering::Relaxed);
    R_FD.store(r, Ordering::Relaxed);

    // 预置 R 端口一条 "seed",供子进程 RECV op 排空。
    let seed = b"seed";
    let n = unsafe {
        libsystem::forma_api::forma_port_send(r as i64, seed.as_ptr(), seed.len(), core::ptr::null(), 0)
    };
    if n < 0 {
        println!("ioqtest: seed send failed");
        return;
    }

    let pid = unsafe { libc::fork() };
    if pid == 0 {
        child();
        unsafe { libc::_exit(0) };
    }
    if pid < 0 {
        println!("ioqtest: fork failed");
        return;
    }

    // 父:等子退出,再对账 CQE 与消息。
    let mut st = 0i32;
    unsafe { libc::waitpid(pid, &mut st, 0) };

    // C:batch1 CQE(submitted=2, fail_mask=0)+ batch2 CQE(submitted=1)
    let mut buf = [0u8; 64];
    let n1 = unsafe {
        libsystem::forma_api::forma_port_tryrecv(c as i64, buf.as_mut_ptr(), buf.len())
    };
    if n1 != 16 {
        println!("ioqtest: FAIL cqe1 n={}", n1);
        return;
    }
    let submitted = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    let fail_mask = u16::from_le_bytes(buf[4..6].try_into().unwrap());
    if submitted != 2 || fail_mask != 0 {
        println!("ioqtest: FAIL cqe1 submitted={} mask={}", submitted, fail_mask);
        return;
    }
    let n2 = unsafe {
        libsystem::forma_api::forma_port_tryrecv(c as i64, buf.as_mut_ptr(), buf.len())
    };
    if n2 != 16 {
        println!("ioqtest: FAIL cqe2 n={}", n2);
        return;
    }
    let submitted2 = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    if submitted2 != 1 {
        println!("ioqtest: FAIL cqe2 submitted={}", submitted2);
        return;
    }

    // T:doorbell(空) + "ping"
    let mut m1 = [0u8; 32];
    let d = unsafe {
        libsystem::forma_api::forma_port_tryrecv(t as i64, m1.as_mut_ptr(), m1.len())
    };
    let mut m2 = [0u8; 32];
    let p = unsafe {
        libsystem::forma_api::forma_port_tryrecv(t as i64, m2.as_mut_ptr(), m2.len())
    };
    if d != 0 || p != 4 || &m2[..4] != b"ping" {
        println!("ioqtest: FAIL target msgs d={} p={}", d, p);
        return;
    }

    // R:已被子进程 RECV op 排空。
    let drained = unsafe {
        libsystem::forma_api::forma_port_tryrecv(r as i64, m1.as_mut_ptr(), m1.len())
    };
    if drained >= 0 {
        println!("ioqtest: FAIL r not drained n={}", drained);
        return;
    }

    println!("ioqtest: PASS");
}

fn child() {
    let t = T_FD.load(Ordering::Relaxed);
    let c = C_FD.load(Ordering::Relaxed);
    let r = R_FD.load(Ordering::Relaxed);

    // batch1:DOORBELL + SEND,完成事件进 C。
    let mut ops = [
        libioq::IoqOp::doorbell(t as u32),
        libioq::IoqOp::send(t as u32, b"ping".as_ptr() as u64, 4),
    ];
    let r1 = libioq::submit(&mut ops, c as u32);
    if r1 != 2 {
        eprintln!("ioqtest[child]: batch1 submit={}", r1);
    }

    // batch2:RECV op 排空 R 的 "seed",CQE 进 C 供父进程对账。
    let mut buf = [0u8; 32];
    let mut ops2 = [libioq::IoqOp::recv(r as u32, buf.as_mut_ptr() as u64, 32)];
    let r2 = libioq::submit(&mut ops2, c as u32);
    if r2 != 1 {
        eprintln!("ioqtest[child]: batch2 submit={} (RECV op)", r2);
    }
}
