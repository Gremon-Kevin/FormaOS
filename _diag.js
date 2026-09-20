const fs = require('fs');

// 1) main.rs: comment out the flush block
let p1 = 'D:/formasrc/src/main.rs';
let s1 = fs.readFileSync(p1, 'utf8');
const NL = s1.includes('\r\n') ? '\r\n' : '\n';
const flushBlock = '            // Flush accumulated boot log to /State/boot.log (best-effort).' + NL +
'            let bl = vga::boot_log_take();' + NL +
'            if !bl.is_empty() {' + NL +
'                match redoxfs_fs::write_file_by_path("/State/boot.log", bl) {' + NL +
'                    Ok(()) => idt::serial_line("[BOOT] boot log flushed to /State/boot.log"),' + NL +
'                    Err(_) => idt::serial_line("[BOOT] boot log flush failed"),' + NL +
'                }' + NL +
'            }';
if (s1.includes(flushBlock)) {
  s1 = s1.replace(flushBlock, '            // bootlog flush temporarily disabled for boot diagnosis');
  fs.writeFileSync(p1, s1, 'utf8');
  console.log('main.rs flush disabled');
} else {
  console.log('main.rs flush block not found');
}

// 2) vga.rs: remove boot_log_push call from write_str
let p2 = 'D:/formasrc/src/modules/graphics/vga.rs';
let s2 = fs.readFileSync(p2, 'utf8');
if (s2.includes('        boot_log_push(s.as_bytes());' + NL)) {
  s2 = s2.replace('        boot_log_push(s.as_bytes());' + NL, '');
  fs.writeFileSync(p2, s2, 'utf8');
  console.log('vga.rs boot_log_push call removed');
} else {
  console.log('vga.rs boot_log_push call not found');
}
