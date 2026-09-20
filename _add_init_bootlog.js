const fs = require('fs');
const p = 'D:/formasrc/userspace/init/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 1) 加 dump_boot_log 函数（在 put_name 之后、main 之前）
const anchor1 = 'fn main() {';
const fn_code =
'fn dump_boot_log() {' + NL +
'    let path = b"/State/boot.log\\0";' + NL +
'    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644) };' + NL +
'    if fd < 0 { return; }' + NL +
'    let mut buf = [0u8; 4096];' + NL +
'    loop {' + NL +
'        let n = unsafe { libsystem::forma_api::forma_boot_log_dump(buf.as_mut_ptr(), buf.len()) };' + NL +
'        if n <= 0 { break; }' + NL +
'        let w = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, n as usize) };' + NL +
'        if w <= 0 { break; }' + NL +
'        if (n as usize) < buf.len() { break; }' + NL +
'    }' + NL +
'    unsafe { libc::close(fd); }' + NL +
'    put_str("[init] boot.log dumped\\n");' + NL +
'}' + NL +
NL;

// 2) 在 main() 开头 put_str 之后调用
const anchor2 = '    put_str("[init] started sysmgr pid=");';

if (s.includes(anchor1) && s.includes(anchor2)) {
    s = s.replace(anchor1, fn_code + anchor1);
    s = s.replace(anchor2, '    dump_boot_log();' + NL + anchor2);
    fs.writeFileSync(p, s, 'utf8');
    console.log('init dump_boot_log added');
} else { console.log('NOT FOUND'); }
