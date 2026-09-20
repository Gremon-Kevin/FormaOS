const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/completion.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const old =
'fn collect_dir_matches(dir: &[u8], prefix: &[u8], insensitive: bool, names: &mut [[u8; PATH_MAX]; 32], lens: &mut [usize; 32], mc: &mut usize) {' + NL +
'    let mut dir_buf = [0u8; PATH_MAX];' + NL +
'    utils::copy_cstr(dir, &mut dir_buf);' + NL +
'    let fd = unsafe { libc::open(dir_buf.as_ptr() as *const libc::c_char, libc::O_RDONLY) }; if fd < 0 { return; }' + NL +
'    let mut list_buf = [0u8; 2048]; let nr = unsafe { libc::getdents(fd, list_buf.as_mut_ptr() as *mut libc::c_char, list_buf.len()) }; unsafe { libc::close(fd) }; if nr <= 0 { return; }' + NL +
'    let data = &list_buf[..(nr as usize).min(list_buf.len())]; let mut s = 0usize;' + NL +
'    for i in 0..=data.len() { let end = i == data.len(); if end || data[i] == b\'\\n\' || data[i] == b\' \' || data[i] == b\'\\t\' || data[i] == 0 { let name = &data[s..i]; add_match(name, prefix, insensitive, names, lens, mc); s = i + 1; } }' + NL +
'}';

const nw =
'fn collect_dir_matches(dir: &[u8], prefix: &[u8], insensitive: bool, names: &mut [[u8; PATH_MAX]; 32], lens: &mut [usize; 32], mc: &mut usize) {' + NL +
'    let mut dir_buf = [0u8; PATH_MAX];' + NL +
'    utils::copy_cstr(dir, &mut dir_buf);' + NL +
'    let fd = unsafe { libc::open(dir_buf.as_ptr() as *const libc::c_char, libc::O_RDONLY) }; if fd < 0 { return; }' + NL +
'    let mut buf = [0u8; 2048]; let nr = unsafe { libc::getdents64(fd, buf.as_mut_ptr() as *mut libc::dirent64, buf.len()) }; unsafe { libc::close(fd) }; if nr <= 0 { return; }' + NL +
'    let data = &buf[..(nr as usize).min(buf.len())]; let mut off = 0usize;' + NL +
'    while off + 19 <= data.len() {' + NL +
'        let reclen = u16::from_le_bytes([data[off + 16], data[off + 17]]) as usize;' + NL +
'        if reclen < 20 || off + reclen > data.len() { break; }' + NL +
'        let name_start = off + 19;' + NL +
'        let name_end = data[name_start..off + reclen].iter().position(|&c| c == 0).map(|n| name_start + n).unwrap_or(off + reclen);' + NL +
'        let name = &data[name_start..name_end];' + NL +
'        if !name.is_empty() && name != b"." && name != b".." { add_match(name, prefix, insensitive, names, lens, mc); }' + NL +
'        off += reclen;' + NL +
'    }' + NL +
'}';

if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('collect_dir_matches fixed');
} else {
    console.log('NOT FOUND');
}
