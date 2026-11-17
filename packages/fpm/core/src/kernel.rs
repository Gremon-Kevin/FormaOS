//! 设备端内核 BundleRegistry 客户端。
//!
//! 目标态下 registry.db 由内核独占；用户态所有安装/卸载/查询都通过
//! sys_bundle_*（924-932）。宿主测试使用 `cfg(not(target_os = "forma"))`
//! 的空实现，lifecycle 的回退路径仍走本地 Registry。

use crate::registry::{flags, Entry};
use std::{ffi::CString, io, path::Path};

#[cfg(target_os = "forma")]
mod sys {
    extern "C" {
        pub fn fpm_bundle_prepare(path: *const u8) -> i64;
        pub fn fpm_bundle_commit(token: u64, path: *const u8) -> i64;
        pub fn fpm_bundle_install_system(path: *const u8) -> i64;
        pub fn fpm_bundle_uninstall(id: u32, orphans: *mut u8, orphans_len: u64) -> i64;
        pub fn fpm_bundle_query(key: *const u8, out: *mut u8, len: u64, id: u32) -> i64;
        pub fn fpm_bundle_list(out: *mut u8, len: u64) -> i64;
        pub fn fpm_bundle_verify(id: u32, out: *mut u8, len: u64) -> i64;
        pub fn fpm_bundle_set_flags(id: u32, mask: u32, value: u32) -> i64;
        pub fn fpm_bundle_set_active(id: u32) -> i64;
        pub fn fpm_bundle_set_runtime_binding(id: u32, ids: *const u32, count: u32) -> i64;
        pub fn fpm_bundle_system_lease(op: u32, pid: u32, update_id: *const u8) -> i64;
    }
}

pub const RECORD_FIXED: usize = 4 + 4 + 1 + 4 + 6 + 4 + 4 + 1 + 2 + 64 + 4 + 4 + 32;

fn check(ret: i64) -> io::Result<usize> {
    if ret < 0 {
        Err(io::Error::from_raw_os_error((-ret) as i32))
    } else {
        Ok(ret as usize)
    }
}

fn c_path(path: &Path) -> io::Result<CString> {
    let text = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path is not UTF-8"))?;
    CString::new(text).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "record truncated"))?;
        if end > self.bytes.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "record truncated"));
        }
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn text(&mut self) -> io::Result<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "record text is not UTF-8"))
    }
}

pub fn decode_record(bytes: &[u8]) -> io::Result<Entry> {
    if bytes.len() < RECORD_FIXED {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "record too small"));
    }
    let mut r = Reader::new(bytes);
    let total = r.u32()? as usize;
    if total != bytes.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "record length mismatch"));
    }
    let id = r.u32()?;
    let type_ = r.u8()?;
    let entry_flags = r.u32()?;
    let major = r.u16()?;
    let minor = r.u16()?;
    let patch = r.u16()?;
    let dep_count = r.u32()?;
    let process_refcount = r.u32()?;
    let source = r.u8()?;
    let _min_kernel_abi = r.u16()?;
    let name_bytes = r.take(64)?;
    let name_len = name_bytes
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(name_bytes.len());
    let name = String::from_utf8_lossy(&name_bytes[..name_len]).into_owned();
    let bundle_id = r.text()?;
    let path = r.text()?;
    let hash = r.take(32)?;
    let runtime_count = r.u32()? as usize;
    let mut resolved_runtimes = Vec::with_capacity(runtime_count);
    for _ in 0..runtime_count {
        resolved_runtimes.push(r.u32()?);
    }
    Ok(Entry {
        id,
        bundle_type: if type_ == 1 { "runtime".into() } else { "app".into() },
        name,
        bundle_id,
        version: format!("{major}.{minor}.{patch}"),
        path,
        flags: entry_flags,
        dep_count,
        process_refcount,
        resolved_runtimes,
        source_type: match source {
            2 => "remote".into(),
            1 => "local".into(),
            _ => "preinstalled".into(),
        },
        manifest_hash: hash.iter().map(|b| format!("{b:02x}")).collect(),
        system: entry_flags & flags::SYSTEM != 0,
    })
}

pub fn decode_records(bytes: &[u8]) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        if bytes.len() - at < 4 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated record header"));
        }
        let total = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        if total < 4 || at + total > bytes.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated record"));
        }
        out.push(decode_record(&bytes[at..at + total])?);
        at += total;
    }
    Ok(out)
}

#[cfg(target_os = "forma")]
fn call_buffer(mut make: impl FnMut(*mut u8, u64) -> i64) -> io::Result<Vec<u8>> {
    let mut capacity = 64 * 1024;
    loop {
        let mut buffer = vec![0u8; capacity];
        match make(buffer.as_mut_ptr(), capacity as u64) {
            ret if ret >= 0 => {
                buffer.truncate(ret as usize);
                return Ok(buffer);
            }
            ret if -ret == 14 && capacity < 4 * 1024 * 1024 => {
                // EFAULT 在缓冲区不足时触发；扩容重试。
                capacity *= 2;
            }
            ret => return Err(io::Error::from_raw_os_error((-ret) as i32)),
        }
    }
}

#[cfg(not(target_os = "forma"))]
fn call_buffer(_make: impl FnMut(*mut u8, u64) -> i64) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "kernel bundle registry is only available on FormaOS",
    ))
}

#[cfg(target_os = "forma")]
pub fn prepare(manifest_path: &Path) -> io::Result<u64> {
    let path = c_path(manifest_path)?;
    let ret = unsafe { sys::fpm_bundle_prepare(path.as_ptr() as *const u8) };
    Ok(check(ret)? as u64)
}

#[cfg(not(target_os = "forma"))]
pub fn prepare(_manifest_path: &Path) -> io::Result<u64> {
    call_buffer(|_, _| -95).map(|_| 0)
}

#[cfg(target_os = "forma")]
pub fn commit(token: u64, final_path: &Path) -> io::Result<u32> {
    let path = c_path(final_path)?;
    let ret = unsafe { sys::fpm_bundle_commit(token, path.as_ptr() as *const u8) };
    Ok(check(ret)? as u32)
}

#[cfg(not(target_os = "forma"))]
pub fn commit(_token: u64, _final_path: &Path) -> io::Result<u32> {
    call_buffer(|_, _| -95).map(|_| 0)
}

#[cfg(target_os = "forma")]
pub fn install_system(manifest_path: &Path) -> io::Result<u32> {
    let path = c_path(manifest_path)?;
    let ret = unsafe { sys::fpm_bundle_install_system(path.as_ptr() as *const u8) };
    Ok(check(ret)? as u32)
}

#[cfg(not(target_os = "forma"))]
pub fn install_system(_manifest_path: &Path) -> io::Result<u32> {
    call_buffer(|_, _| -95).map(|_| 0)
}

#[cfg(target_os = "forma")]
pub fn uninstall(id: u32) -> io::Result<(u32, Vec<u32>)> {
    let mut buffer = vec![0u8; 4 + 64 * 4];
    let ret = unsafe {
        sys::fpm_bundle_uninstall(id, buffer.as_mut_ptr(), buffer.len() as u64)
    };
    let status = check(ret)? as u32;
    if status > 1 || buffer.len() < 4 {
        return Ok((status, Vec::new()));
    }
    let count = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
    if 4 + count * 4 > buffer.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "orphan list truncated"));
    }
    let mut orphans = Vec::with_capacity(count);
    for index in 0..count {
        let at = 4 + index * 4;
        orphans.push(u32::from_le_bytes([
            buffer[at],
            buffer[at + 1],
            buffer[at + 2],
            buffer[at + 3],
        ]));
    }
    Ok((status, orphans))
}

#[cfg(not(target_os = "forma"))]
pub fn uninstall(_id: u32) -> io::Result<(u32, Vec<u32>)> {
    call_buffer(|_, _| -95).map(|_| (0, Vec::new()))
}

#[cfg(target_os = "forma")]
pub fn list() -> io::Result<Vec<Entry>> {
    let bytes = call_buffer(|out, len| unsafe { sys::fpm_bundle_list(out, len) })?;
    decode_records(&bytes)
}

#[cfg(not(target_os = "forma"))]
pub fn list() -> io::Result<Vec<Entry>> {
    call_buffer(|_, _| -95).map(|_| Vec::new())
}

#[cfg(target_os = "forma")]
pub fn query(name: &str) -> io::Result<Entry> {
    let key = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "name contains NUL"))?;
    let bytes = call_buffer(|out, len| unsafe {
        sys::fpm_bundle_query(key.as_ptr() as *const u8, out, len, 0)
    })?;
    decode_records(&bytes)?
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")))
}

#[cfg(not(target_os = "forma"))]
pub fn query(_name: &str) -> io::Result<Entry> {
    call_buffer(|_, _| -95).map(|_| unreachable!())
}

#[cfg(target_os = "forma")]
pub fn verify(id: u32) -> io::Result<(bool, String)> {
    let bytes = call_buffer(|out, len| unsafe { sys::fpm_bundle_verify(id, out, len) })?;
    let mut r = Reader::new(&bytes);
    let _total = r.u32()?;
    let _id = r.u32()?;
    let valid = r.u8()? != 0;
    let reason_len = r.u32()? as usize;
    let reason = String::from_utf8_lossy(r.take(reason_len)?).into_owned();
    Ok((valid, reason))
}

#[cfg(not(target_os = "forma"))]
pub fn verify(_id: u32) -> io::Result<(bool, String)> {
    call_buffer(|_, _| -95).map(|_| (false, "unsupported".into()))
}

#[cfg(target_os = "forma")]
pub fn set_flags(id: u32, mask: u32, value: u32) -> io::Result<()> {
    check(unsafe { sys::fpm_bundle_set_flags(id, mask, value) })?;
    Ok(())
}

#[cfg(not(target_os = "forma"))]
pub fn set_flags(_id: u32, _mask: u32, _value: u32) -> io::Result<()> {
    call_buffer(|_, _| -95).map(|_| ())
}

#[cfg(target_os = "forma")]
pub fn set_active(id: u32) -> io::Result<()> {
    check(unsafe { sys::fpm_bundle_set_active(id) })?;
    Ok(())
}

#[cfg(not(target_os = "forma"))]
pub fn set_active(_id: u32) -> io::Result<()> {
    call_buffer(|_, _| -95).map(|_| ())
}

#[cfg(target_os = "forma")]
pub fn set_runtime_binding(id: u32, ids: &[u32]) -> io::Result<()> {
    check(unsafe { sys::fpm_bundle_set_runtime_binding(id, ids.as_ptr(), ids.len() as u32) })?;
    Ok(())
}

#[cfg(not(target_os = "forma"))]
pub fn set_runtime_binding(_id: u32, _ids: &[u32]) -> io::Result<()> {
    call_buffer(|_, _| -95).map(|_| ())
}

#[cfg(target_os = "forma")]
pub fn system_lease(op: u32, pid: u32, update_id: &str) -> io::Result<()> {
    let id = CString::new(update_id)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "update_id contains NUL"))?;
    check(unsafe { sys::fpm_bundle_system_lease(op, pid, id.as_ptr() as *const u8) })?;
    Ok(())
}

#[cfg(not(target_os = "forma"))]
pub fn system_lease(_op: u32, _pid: u32, _update_id: &str) -> io::Result<()> {
    call_buffer(|_, _| -95).map(|_| ())
}
