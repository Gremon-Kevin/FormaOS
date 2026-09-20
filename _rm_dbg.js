const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/completion.rs';
let s = fs.readFileSync(p, 'utf8');
const re = /    let file_prefix = if let Some\(slash\) = tok\.iter\(\)\.rposition\(\|&c\| c == b'\/'\) \{ &tok\[slash \+ 1\.\.\] \} else \{ tok \};\s*\/\/ TEMP DEBUG[\s\S]*?crate::io::puts\(b"\\r\\n"\); \}/;
s = s.replace(re, "    let file_prefix = if let Some(slash) = tok.iter().rposition(|&c| c == b'/') { &tok[slash + 1..] } else { tok };");
fs.writeFileSync(p, s);
console.log('debug removed');
