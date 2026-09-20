const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/lib.rs';
let t = fs.readFileSync(p, 'utf8');
if (!t.includes('FORMA_BRANCH_ACTIVE')) {
  t = t.replace(
    '    } else if #[cfg(target_os = "forma")] {',
    '    } else if #[cfg(target_os = "forma")] {\r\n        compile_error!("FORMA_BRANCH_ACTIVE");'
  );
}
fs.writeFileSync(p, t, 'utf8');
console.log('forma marker:', t.includes('FORMA_BRANCH_ACTIVE'), 'else marker:', t.includes('ELSE_BRANCH_ACTIVE'));
