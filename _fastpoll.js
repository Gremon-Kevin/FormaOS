const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/editor.rs';
let s = fs.readFileSync(p, 'utf8');
const old = 'let ts = libc::timespec { tv_sec: 0, tv_nsec: 50_000_000 };';
const nw = 'let ts = libc::timespec { tv_sec: 0, tv_nsec: 2_000_000 };';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('nanospeed 2ms');
} else { console.log('NOT FOUND'); }
