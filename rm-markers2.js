const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/lib.rs';
let t = fs.readFileSync(p, 'utf8');
const before = t;
t = t.split('        compile_error!("FORMA_BRANCH_ACTIVE");\r\n').join('');
t = t.split('        compile_error!("ELSE_BRANCH_ACTIVE");\r\n').join('');
fs.writeFileSync(p, t, 'utf8');
console.log('FORMA removed:', !t.includes('FORMA_BRANCH_ACTIVE'), 'ELSE removed:', !t.includes('ELSE_BRANCH_ACTIVE'), 'changed:', before !== t);
