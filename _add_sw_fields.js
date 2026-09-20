const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 加字段到 struct
s = s.replace(
  '    cells: [Cell; COLS * ROWS],' + NL +
  '}',
  '    cells: [Cell; COLS * ROWS],' + NL +
  '    sw_row: usize,' + NL +
  '    sw_col: usize,' + NL +
  '    sw_dirty: bool,' + NL +
  '}'
);

// new() 初始化
s = s.replace(
  '            cells: [Cell { byte: 0, attr: 0x07 }; COLS * ROWS],' + NL +
  '        }',
  '            cells: [Cell { byte: 0, attr: 0x07 }; COLS * ROWS],' + NL +
  '            sw_row: 0,' + NL +
  '            sw_col: 0,' + NL +
  '            sw_dirty: false,' + NL +
  '        }'
);

fs.writeFileSync(p, s, 'utf8');
console.log('sw fields added to Writer struct');
