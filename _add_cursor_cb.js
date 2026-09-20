const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 1) Writer 结构加 cursor_move 字段
const old1 = '    sw_row: usize,' + NL + '    sw_col: usize,' + NL + '    sw_dirty: bool,' + NL + '}';
const new1 =
'    sw_row: usize,' + NL +
'    sw_col: usize,' + NL +
'    sw_dirty: bool,' + NL +
'    cursor_move: Option<unsafe fn(x: u32, y: u32, visible: bool)>,' + NL +
'}';

// 2) Writer::new 初始化 cursor_move: None
const old2 = '            sw_row: 0,' + NL + '            sw_col: 0,' + NL + '            sw_dirty: false,';
const new2 = old2 + NL + '            cursor_move: None,';

// 3) update_hw_cursor 里调 cursor_move
const old3 = '    pub fn update_hw_cursor(&self) {' + NL + '        let pos: u16 = (self.row * COLS + self.col) as u16;' + NL + '        unsafe {' + NL + '            io::outb(0x3D4, 0x0F);' + NL + '            io::outb(0x3D5, (pos & 0xFF) as u8);' + NL + '            io::outb(0x3D4, 0x0E);' + NL + '            io::outb(0x3D5, ((pos >> 8) & 0xFF) as u8);' + NL + '        }' + NL + '    }';
const new3 =
'    pub fn update_hw_cursor(&self) {' + NL +
'        let pos: u16 = (self.row * COLS + self.col) as u16;' + NL +
'        unsafe {' + NL +
'            io::outb(0x3D4, 0x0F);' + NL +
'            io::outb(0x3D5, (pos & 0xFF) as u8);' + NL +
'            io::outb(0x3D4, 0x0E);' + NL +
'            io::outb(0x3D5, ((pos >> 8) & 0xFF) as u8);' + NL +
'        }' + NL +
'        if let Some(cm) = self.cursor_move {' + NL +
'            if let Some(fb) = &self.framebuffer {' + NL +
'                let scale = fb.scale as u32;' + NL +
'                let x = (self.col * FONT_WIDTH as usize * scale as usize) as u32;' + NL +
'                let y = (self.row * FONT_HEIGHT as usize * scale as usize) as u32;' + NL +
'                unsafe { cm(x, y, true); }' + NL +
'            }' + NL +
'        }' + NL +
'    }';

if (s.includes(old1) && s.includes(old2) && s.includes(old3)) {
    s = s.replace(old1, new1).replace(old2, new2).replace(old3, new3);
    fs.writeFileSync(p, s, 'utf8');
    console.log('cursor_move callback added');
} else { console.log('NOT FOUND'); }
