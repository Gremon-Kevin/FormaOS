const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/lib.rs';
let t = fs.readFileSync(p, 'utf8');
t = t.replace('        compile_error!("FORMA_BRANCH_ACTIVE");\r\n', '');
t = t.replace('        compile_error!("ELSE_BRANCH_ACTIVE");\r\n', '');
fs.writeFileSync(p, t, 'utf8');
console.log('markers removed:', !t.includes('FORMA_BRANCH_ACTIVE') && !t.includes('ELSE_BRANCH_ACTIVE'));
