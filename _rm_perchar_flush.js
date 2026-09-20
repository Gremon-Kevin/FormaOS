const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const re = /if let Some\(flush_rect\) = self\.flush_rect \{\s*unsafe \{ flush_rect\([^}]*\) \};\s*\}/;
if (!re.test(s)) { console.log('re no match'); process.exit(1); }
s = s.replace(re, '// batch flush by caller');
fs.writeFileSync(p, s);
console.log('done');
