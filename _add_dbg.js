const fs = require('fs');
const p = 'D:/formasrc/userspace/tty/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';
const old = '            if n > 0 {' + NL +
'                for &ch in &ibuf[..n as usize] {' + NL +
'                    sync_line_state(mfd as u32, &mut st);' + NL +
'                    match libtty::tty_line_edit(ch, &mut st) {';
const nw = '            if n > 0 {' + NL +
'                for &ch in &ibuf[..n as usize] {' + NL +
'                    sync_line_state(mfd as u32, &mut st);' + NL +
'                    let _ = writeln!(out, "[DBG] ch={:#04x} icanon={}", ch, st.icanon);' + NL +
'                    let _ = out.flush();' + NL +
'                    match libtty::tty_line_edit(ch, &mut st) {';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('dbg added');
} else {
    console.log('NOT FOUND');
}
