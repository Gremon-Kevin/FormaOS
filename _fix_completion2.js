const fs = require('fs');
let p = 'D:/formasrc/userspace/sh/src/completion.rs';
let s = fs.readFileSync(p, 'utf8');
s = s.replace(/ed\.pos/g, 'ed.cursor');
fs.writeFileSync(p, s, 'utf8');
console.log('completion.rs: ed.pos -> ed.cursor');

// Fix zeroed unsafe block in main.rs
p = 'D:/formasrc/userspace/sh/src/main.rs';
s = fs.readFileSync(p, 'utf8');
s = s.replace(
    'let mut tio = core::mem::zeroed::<libc::termios>();',
    'let mut tio = unsafe { core::mem::zeroed::<libc::termios>() };'
);
fs.writeFileSync(p, s, 'utf8');
console.log('main.rs: zeroed wrapped in unsafe');
