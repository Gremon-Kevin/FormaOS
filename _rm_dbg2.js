const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/completion.rs';
let lines = fs.readFileSync(p, 'utf8').split(/\r?\n/);
// remove lines 13-14 (0-indexed 12,13)
lines.splice(12, 2);
fs.writeFileSync(p, lines.join('\n'));
console.log('debug lines removed');
