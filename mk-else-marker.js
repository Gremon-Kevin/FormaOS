const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/lib.rs';
let t = fs.readFileSync(p, 'utf8');
t = t.replace(
  '// non-supported targets: empty...\r\n    }\r\n}',
  '// non-supported targets: empty...\r\n        compile_error!("ELSE_BRANCH_ACTIVE");\r\n    }\r\n}'
);
fs.writeFileSync(p, t, 'utf8');
console.log('ok', t.includes('ELSE_BRANCH_ACTIVE'));
