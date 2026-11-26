//! Cooperative asynchronous file I/O (AIO).
//!
//! POSIX read/write stay synchronous. This is an explicit submit/completion
//! API for media/AI/high-throughput callers:
//!   submit(fd, op, offset, buf, len, completion_port_fd) -> request id
//!   cancel(id) -> 0 / EAGAIN
//!   poll() -> run pending requests (also driven from scheduler idle)
//!
//! Completion is a 24-byte record sent to `completion_port_fd`:
//!   [id u64][result i64][op u32][pad u32]
//! result >= 0 = bytes, < 0 = -errno.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::SpinLock;

pub const AIO_READ: u8 = 0;
pub const AIO_WRITE: u8 = 1;
pub const AIO_MAX_LEN: usize = 1024 * 1024;
pub const AIO_QUEUE_MAX: usize = 256;
pub const AIO_CANCELLED: i32 = -125; // ECANCELED

struct Req {
    id: u64,
    pid: u32,
    tid: u32,
    fd: usize,
    op: u8,
    offset: u64,
    user_buf: u64,
    len: usize,
    data: Vec<u8>,
    completion_port: u32,
}

static QUEUE: SpinLock<Vec<Req>> = SpinLock::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn send_cqe(port: u32, id: u64, result: i64, op: u8) {
    if port == 0 {
        return;
    }
    let mut rec = [0u8; 24];
    rec[0..8].copy_from_slice(&id.to_le_bytes());
    rec[8..16].copy_from_slice(&result.to_le_bytes());
    rec[16..20].copy_from_slice(&(op as u32).to_le_bytes());
    let msg = crate::ipc_port::PortMessage {
        msg_type: crate::ipc_port::msg_type::DATA,
        data: rec.to_vec(),
        caps: Vec::new(),
        band: 0,
    };
    let _ = crate::ipc_port::port_enqueue(port, msg);
}

pub fn submit(
    fd: usize,
    op: u8,
    offset: u64,
    user_buf: u64,
    len: usize,
    data: Vec<u8>,
    completion_port: u32,
) -> Result<u64, i32> {
    if op != AIO_READ && op != AIO_WRITE {
        return Err(crate::syscall::EINVAL);
    }
    if len > AIO_MAX_LEN {
        return Err(crate::syscall::EINVAL);
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let mut q = QUEUE.lock();
    if q.len() >= AIO_QUEUE_MAX {
        return Err(crate::syscall::EAGAIN);
    }
    q.push(Req {
        id,
        pid: crate::sched::current_pid(),
        tid: crate::sched::current_tid(),
        fd,
        op,
        offset,
        user_buf,
        len,
        data,
        completion_port,
    });
    Ok(id)
}

/// 进程退出：丢弃该进程所有未执行请求（用户缓冲即将失效）。
pub fn drop_pid(pid: u32) {
    QUEUE.lock().retain(|r| r.pid != pid);
}

pub fn cancel(id: u64) -> i32 {
    let removed = {
        let mut q = QUEUE.lock();
        match q.iter().position(|r| r.id == id) {
            Some(i) => Some(q.remove(i)),
            None => None,
        }
    };
    match removed {
        Some(r) => {
            send_cqe(r.completion_port, r.id, AIO_CANCELLED as i64, r.op);
            0
        }
        None => crate::syscall::EAGAIN,
    }
}

/// Copy `data` into a target process page table. Runs with the process slot
/// lock held so exit/munmap cannot pull the frame out from under us.
fn copy_to_pid(pid: u32, va: u64, data: &[u8]) -> Result<(), i32> {
    crate::process::with_process(pid, |p| {
        let mut done = 0usize;
        while done < data.len() {
            let cur = va.wrapping_add(done as u64);
            if !crate::vmm::ensure_user_writable(&p.page_dir, &p.vmas, cur) {
                return Err(crate::syscall::EFAULT);
            }
            let off = (cur & 0xFFF) as usize;
            let n = (data.len() - done).min(0x1000 - off);
            crate::vmm::write_user(&p.page_dir, cur, &data[done..done + n]);
            done += n;
        }
        Ok(())
    })
    .unwrap_or(Err(crate::syscall::EIO))
}

fn finish(req: Req) {
    let result: i64 = match req.op {
        AIO_READ => {
            let mut buf = alloc::vec![0u8; req.len];
            match crate::vfs::pread(req.fd, req.offset, &mut buf) {
                Ok(n) => match copy_to_pid(req.pid, req.user_buf, &buf[..n]) {
                    Ok(()) => n as i64,
                    Err(e) => e as i64,
                },
                Err(_) => crate::syscall::EIO as i64,
            }
        }
        AIO_WRITE => match crate::vfs::pwrite(req.fd, req.offset, &req.data) {
            Ok(n) => n as i64,
            Err(_) => crate::syscall::EIO as i64,
        },
        _ => crate::syscall::EINVAL as i64,
    };
    send_cqe(req.completion_port, req.id, result, req.op);
}

/// Execute one pending request. Called from scheduler idle and aio_poll.
pub fn run_one() -> bool {
    let req = {
        let mut q = QUEUE.lock();
        if q.is_empty() {
            return false;
        }
        q.remove(0)
    };
    finish(req);
    true
}

/// Drive a bounded number of requests from the caller context.
pub fn run_batch(max: usize) -> usize {
    let mut n = 0usize;
    while n < max && run_one() {
        n += 1;
    }
    n
}
