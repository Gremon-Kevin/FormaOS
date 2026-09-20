const fs = require('fs');
const p = 'D:/formasrc/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const old =
  '        Ok(()) => {' + NL +
  '            println!("[RedoxFS] Mounted OK");' + NL +
  '            idt::serial_line("[RedoxFS] Mounted OK");' + NL +
  '            // bootlog flush temporarily disabled for boot diagnosis' + NL +
  '        }';
const newStr =
  '        Ok(()) => {' + NL +
  '            println!("[RedoxFS] Mounted OK");' + NL +
  '            idt::serial_line("[RedoxFS] Mounted OK");' + NL +
  '            // Flush boot console log to /State/boot.log (pre-created in rootfs).' + NL +
  '            let log = vga::boot_log_take();' + NL +
  '            let nid = redoxfs_fs::resolve_node_id("/State/boot.log");' + NL +
  '            if nid != 0 && !log.is_empty() {' + NL +
  '                redoxfs_fs::write_at_by_node_id(nid, 0, log);' + NL +
  '            }' + NL +
  '        }';

if (s.includes(old)) {
  s = s.replace(old, newStr);
  fs.writeFileSync(p, s, 'utf8');
  console.log('main.rs: boot.log flush added');
} else {
  console.log('pattern not found');
}
