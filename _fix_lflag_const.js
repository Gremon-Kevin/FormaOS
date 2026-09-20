const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/x86_64.rs';
let s = fs.readFileSync(p, 'utf8');
// Change termios-related constants from c_ulong to c_uint
const fixes = [
  [/pub const ICANON: c_ulong = /g, 'pub const ICANON: c_uint = '],
  [/pub const ECHO: c_ulong = /g, 'pub const ECHO: c_uint = '],
  [/pub const ISIG: c_ulong = /g, 'pub const ISIG: c_uint = '],
  [/pub const ICRNL: c_ulong = /g, 'pub const ICRNL: c_uint = '],
  [/pub const INLCR: c_ulong = /g, 'pub const INLCR: c_uint = '],
  [/pub const IGNCR: c_ulong = /g, 'pub const IGNCR: c_uint = '],
  [/pub const OPOST: c_ulong = /g, 'pub const OPOST: c_uint = '],
  [/pub const ONLCR: c_ulong = /g, 'pub const ONLCR: c_uint = '],
  [/pub const CS8: c_ulong = /g, 'pub const CS8: c_uint = '],
  [/pub const CLOCAL: c_ulong = /g, 'pub const CLOCAL: c_uint = '],
  [/pub const CREAD: c_ulong = /g, 'pub const CREAD: c_uint = '],
];
let n = 0;
for (const [re, rep] of fixes) {
  s = s.replace(re, (m) => { n++; return rep; });
}
fs.writeFileSync(p, s);
console.log('changed', n, 'constants to c_uint');
