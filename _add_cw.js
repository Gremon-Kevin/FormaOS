const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';
const anchor = 'pub fn enable_framebuffer(info: &crate::boot_info::BootInfo) -> bool {' + NL +
'    WRITER.get().enable_framebuffer(info)' + NL +
'}';
const add = anchor + NL + NL +
'/// Render user bytes into the kernel console (mirrors to GPU framebuffer).' + NL +
'/// Used by SYS_forma_console_write (373).' + NL +
'pub fn console_write(data: &[u8]) {' + NL +
'    if let Ok(s) = core::str::from_utf8(data) {' + NL +
'        WRITER.get().write_str_raw(s);' + NL +
'    }' + NL +
'}';
if (s.includes(anchor) && !s.includes('pub fn console_write')) {
  s = s.replace(anchor, add);
  fs.writeFileSync(p, s, 'utf8');
  console.log('console_write added');
} else {
  console.log('skip');
}
