const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/editor.rs';
let s = fs.readFileSync(p, 'utf8');
s = s.split('crate::io::put_byte(0x08);').join('crate::io::puts(&[0x08]);');
s = s.split("crate::io::put_byte(b' ');").join("crate::io::puts(&[b' ']);");
s = s.split('crate::io::put_byte(c);').join('crate::io::puts(&[c]);');
fs.writeFileSync(p, s, 'utf8');
console.log('fixed');
