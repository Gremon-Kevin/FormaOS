const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const oldStart = `fn main() {${NL}    // 作业控制：sh 自成进程组（组首 = sh pid），前台命令组切换的基础。${NL}    let _ = unsafe { libc::setpgid(0, 0) };${NL}    io::puts(b"\\n");`;
const newStart = `fn main() {${NL}    // 作业控制：sh 自成进程组（组首 = sh pid），前台命令组切换的基础。${NL}    let _ = unsafe { libc::setpgid(0, 0) };${NL}${NL}    // 切 raw 模式：关 ICANON/ECHO/ISIG，逐字符 read 不阻塞整行。${NL}    // sh 自己做行编辑（回显/退格/tab 补全）。${NL}    let mut tio = core::mem::zeroed::<libc::termios>();${NL}    if unsafe { libc::tcgetattr(0, &mut tio) } == 0 {${NL}        tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);${NL}        unsafe { libc::tcsetattr(0, libc::TCSANOW, &tio) };${NL}    }${NL}${NL}    io::puts(b"\\n");`;

if (s.includes(oldStart)) {
    s = s.replace(oldStart, newStart);
    fs.writeFileSync(p, s, 'utf8');
    console.log('raw mode added to sh main.rs');
} else {
    console.log('PATTERN NOT FOUND');
}
