const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/completion.rs';
let s = fs.readFileSync(p, 'utf8');
const old = '    let file_prefix = if let Some(slash) = tok.iter().rposition(|&c| c == b\'/\') { &tok[slash + 1..] } else { tok };';
const neu = `    let file_prefix = if let Some(slash) = tok.iter().rposition(|&c| c == b'/') { &tok[slash + 1..] } else { tok };
    // TEMP DEBUG
    unsafe { crate::io::puts(b"\\r\\n[DBG] prefix=["); crate::io::puts(file_prefix); crate::io::puts(b"] tok=["); crate::io::puts(tok); crate::io::puts(b"]\\r\\n"); }`;
if (!s.includes(old)) { console.log('old not found'); process.exit(1); }
s = s.replace(old, neu);
fs.writeFileSync(p, s);
console.log('debug added');
