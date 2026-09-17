// Anonymous pipe compatibility layer over Port stream mode.
// POSIX-facing code retains PipeRead/PipeWrite descriptors, while Port owns
// the buffer and endpoint lifetime. A pipe id is its backing Port id.

use crate::{ipc_port, syscall::{EAGAIN, EBADF, EPIPE}};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PipeError { BadIndex, BrokenPipe, WouldBlock }

fn read_error(errno: i32) -> PipeError {
    match errno { EAGAIN => PipeError::WouldBlock, EBADF => PipeError::BadIndex, _ => PipeError::BadIndex }
}
fn write_error(errno: i32) -> PipeError {
    match errno { EAGAIN => PipeError::WouldBlock, EPIPE => PipeError::BrokenPipe, _ => PipeError::BadIndex }
}

pub fn init() {}

pub fn pipe_create() -> Result<u32, &'static str> {
    let id = ipc_port::port_create_with_class(ipc_port::RtClass::Control).ok_or("out of memory")?;
    if ipc_port::port_setopt(id, ipc_port::PORT_OPT_STREAM).is_err() {
        ipc_port::port_close_recv(id); ipc_port::port_close_send(id);
        return Err("stream initialization failed");
    }
    Ok(id)
}

pub fn pipe_read(id: u32, buf: &mut [u8]) -> Result<usize, PipeError> {
    ipc_port::port_stream_read(id, buf).map_err(read_error)
}
pub fn pipe_write(id: u32, buf: &[u8]) -> Result<usize, PipeError> {
    ipc_port::port_stream_write(id, buf).map_err(write_error)
}
pub fn pipe_close_read(id: u32) { ipc_port::port_close_recv(id); }
pub fn pipe_close_write(id: u32) { ipc_port::port_close_send(id); }
pub fn pipe_add_reader(id: u32) { ipc_port::port_recv_addref(id); }
pub fn pipe_add_writer(id: u32) { ipc_port::port_send_addref(id); }
pub fn pipe_readers(id: u32) -> u32 { ipc_port::port_recv_refs(id) }
pub fn pipe_writers(id: u32) -> u32 { ipc_port::port_send_refs(id) }
pub fn pipe_available(id: u32) -> usize { ipc_port::port_stream_available(id) }
pub fn pipe_space(id: u32) -> usize { ipc_port::port_stream_space(id) }
pub fn pipe_has_data(id: u32) -> bool { pipe_available(id) != 0 }

/// Stream operations already wake both endpoint and poll waiters. Kept as a
/// compatibility no-op for old callers of the former pipe-specific hook.
pub fn pipe_wake_waiters(_id: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pipe_roundtrip_uses_port_stream() {
        let id = pipe_create().unwrap();
        assert_eq!(pipe_write(id, b"hello"), Ok(5));
        let mut out = [0; 5];
        assert_eq!(pipe_read(id, &mut out), Ok(5));
        assert_eq!(&out, b"hello");
        pipe_close_read(id); pipe_close_write(id);
    }
}
