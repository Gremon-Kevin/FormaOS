const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 1) 方法签名加 cursor_move
const old1 =
'    fn enable_virtio_framebuffer(' + NL +
'        &mut self,' + NL +
'        pixels: usize,' + NL +
'        width: usize,' + NL +
'        height: usize,' + NL +
'        stride: usize,' + NL +
'        bgr: bool,' + NL +
'        flush: unsafe fn(),' + NL +
'        flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),' + NL +
'    ) -> bool {';
const new1 = old1.replace('flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),',
    'flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),' + NL +
'        cursor_move: unsafe fn(x: u32, y: u32, visible: bool),');

// 2) 方法体里设置 self.cursor_move
const old2 =
'        self.flush = Some(flush);' + NL +
'        self.flush_rect = Some(flush_rect);' + NL +
'        self.redraw_framebuffer();';
const new2 = old2.replace('self.redraw_framebuffer();',
    'self.cursor_move = Some(cursor_move);' + NL +
'        self.redraw_framebuffer();');

// 3) pub fn enable_virtio_framebuffer 签名加 cursor_move
const old3 =
'pub fn enable_virtio_framebuffer(' + NL +
'    pixels: usize,' + NL +
'    width: usize,' + NL +
'    height: usize,' + NL +
'    stride: usize,' + NL +
'    bgr: bool,' + NL +
'    flush: unsafe fn(),' + NL +
'    flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),' + NL +
') -> bool {' + NL +
'    WRITER.get().enable_virtio_framebuffer(' + NL +
'        pixels, width, height, stride, bgr, flush, flush_rect,' + NL +
'    )' + NL +
'}';
const new3 =
'pub fn enable_virtio_framebuffer(' + NL +
'    pixels: usize,' + NL +
'    width: usize,' + NL +
'    height: usize,' + NL +
'    stride: usize,' + NL +
'    bgr: bool,' + NL +
'    flush: unsafe fn(),' + NL +
'    flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),' + NL +
'    cursor_move: unsafe fn(x: u32, y: u32, visible: bool),' + NL +
') -> bool {' + NL +
'    WRITER.get().enable_virtio_framebuffer(' + NL +
'        pixels, width, height, stride, bgr, flush, flush_rect, cursor_move,' + NL +
'    )' + NL +
'}';

if (s.includes(old1) && s.includes(old2) && s.includes(old3)) {
    s = s.replace(old1, new1).replace(old2, new2).replace(old3, new3);
    fs.writeFileSync(p, s, 'utf8');
    console.log('enable_virtio_framebuffer signature updated');
} else { console.log('NOT FOUND'); }
