const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/x86_64.rs';
let s = fs.readFileSync(p, 'utf8');
// regex replace
s = s.replace(/pub struct termios \{[^}]*\}/m,
`pub struct termios {
    pub c_iflag: c_uint,
    pub c_oflag: c_uint,
    pub c_cflag: c_uint,
    pub c_lflag: c_uint,
    pub c_line: c_uchar,
    pub c_cc: [c_uchar; 32],
    pub c_ispeed: c_uint,
    pub c_ospeed: c_uint,
}`);
fs.writeFileSync(p, s);
console.log('done');
