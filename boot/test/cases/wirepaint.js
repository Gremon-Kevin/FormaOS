// boot/test/cases/wirepaint.js — M1：客户端 shm 像素经 compd 上屏
const fs = require('fs');
const path = require('path');
const { Vm, vgaHas, noCrash, waitText } = require('../testlib');

// 读 QEMU screendump 的 P6 PPM，返回 (x,y) 的 [r,g,b]
function ppmPixel(file, x, y) {
  const buf = fs.readFileSync(file);
  // 解析头：P6\n<w> <h>\n<max>\n，允许 # 注释
  let i = 0;
  const token = () => {
    while (buf[i] === 0x23) { while (buf[i] !== 0x0a) i++; i++; }
    while (buf[i] === 0x20 || buf[i] === 0x0a || buf[i] === 0x0d || buf[i] === 0x09) i++;
    let s = '';
    while (i < buf.length && !/[\s]/.test(String.fromCharCode(buf[i]))) s += String.fromCharCode(buf[i++]);
    return s;
  };
  const magic = token();
  if (magic !== 'P6') throw new Error('not a P6 ppm: ' + magic);
  const w = parseInt(token(), 10);
  const h = parseInt(token(), 10);
  const max = parseInt(token(), 10);
  if (max !== 255) throw new Error('unsupported maxval ' + max);
  // token() 停在分隔空白上并未消费，像素数据从 max 值后的第一个空白+1 开始
  let p = i + 1;
  // 保险：跳过 0x0a/0x0d 组合（\n / \r\n）
  while (buf[p] === 0x0d || buf[p] === 0x0a) p++;
  const off = p + (w * y + x) * 3;
  return [buf[off], buf[off + 1], buf[off + 2], w, h];
}

module.exports = {
  name: 'wirepaint',
  desc: 'M1 第一块像素：客户端 shm → BUFFER_CREATE_SHM(cap) → COMMIT → fb_blit',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wirepaint');
    await waitText(vm, 'WIRE PAINT: PASS', { timeout: 120000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE PAINT: PASS');

    const shot = await vm.screendump('_wirepaint.ppm');
    await vm.stop().catch(() => {});
    if (!shot) throw new Error('screendump failed');
    const [r, gg, b, w, h] = ppmPixel(shot, 600 + 16, 500 + 16);
    console.log(`[wirepaint] pixel@(616,516)=(${r},${gg},${b}) screen=${w}x${h}`);
    // 洋红 0x00FF00FF：RGB 通道对称，Bgr/Rgb 交换都不影响判定
    if (Math.abs(r - 255) > 8 || gg > 8 || Math.abs(b - 255) > 8) {
      throw new Error(`framebuffer pixel is not magenta: (${r},${gg},${b})`);
    }
    console.log('[wirepaint] framebuffer 上确有客户端像素');
  },
};
