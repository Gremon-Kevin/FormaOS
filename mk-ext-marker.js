const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/forma/posix_std_ext.rs';
let t = fs.readFileSync(p, 'utf8');
t = t.replace(
  'extern "C" {\n    pub fn memcpy(',
  'extern "C" {\n    compile_error!("EXT_SYMS_COMPILED");\n    pub fn memcpy('
);
fs.writeFileSync(p, t, 'utf8');
console.log('marker:', t.includes('EXT_SYMS_COMPILED'));
