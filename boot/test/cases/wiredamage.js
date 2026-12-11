// boot/test/cases/wiredamage.js — M2：SURFACE_DAMAGE 只呈现变动子矩形
const fs = require('fs');
const path = require('path');
const { Vm, vgaHas, noCrash, waitText } = require('../testlib');

function ppmPixel(file, x, y) {
  const buf = fs.readFileSync(file);
  let i = 0;
  const token = () => {
    while (buf[i] === 0x23) { while (buf[i] !== 0x0a) i++; i++; }
    while (buf[i] === 0x20 || buf[i] === 0x0a || buf[i] === 0x0d || buf[i] === 0x09) i++;
    let s = '';
    while (i < buf.length && !/[\s]/.test(String.fromCharCode(buf[i]))) s += String.fromCharCode(buf[i++]);
    return s;
  };
  if (token() !== 'P6') throw new Error('not a P6 ppm');
  const w = parseInt(token(), 10);
  const h = parseInt(token(), 10);
  if (parseInt(token(), 10) !== 255) throw new Error('unsupported maxval');
  let p = i + 1;
  while (buf[p] === 0x0d || buf[p] === 0x0a) p++;
  const off = p + (w * y + x) * 3;
  return [buf[off], buf[off + 1], buf[off + 2], w, h];
}

const MAGENTA = [255, 0, 255];
const GREEN = [0, 255, 0];

function expect(label, got, want) {
  const px = got.slice(0, 3);
  const bad = px.some((v, i) => Math.abs(v - want[i]) > 8);
  console.log(`[wiredamage] ${label} = (${px.join(',')}) 期望 (${want.join(',')})`);
  if (bad) throw new Error(`${label} 期望 (${want.join(',')}) 实得 (${px.join(',')})`);
}

module.exports = {
  name: 'wiredamage',
  desc: 'M2 damage：SURFACE_DAMAGE 子矩形只重合成那块，damage 不粘帧',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wiredamage');
    await waitText(vm, 'WIRE DAMAGE: PASS', { timeout: 150000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE DAMAGE: PASS');

    const shot = await vm.screendump('_wiredamage.ppm');
    await vm.stop().catch(() => {});
    if (!shot) throw new Error('screendump failed');

    // 窗口 400,300 200x200；子矩形 (40,40)-(100,100) 改绿 → 屏幕 440..500 / 340..400
    expect('子矩形内(450,350)', ppmPixel(shot, 450, 350), GREEN);
    expect('子矩形内右下(495,395)', ppmPixel(shot, 495, 395), GREEN);
    expect('子矩形外(435,335)', ppmPixel(shot, 435, 335), MAGENTA);
    expect('子矩形外下方(520,420)', ppmPixel(shot, 520, 420), MAGENTA);
    console.log('[wiredamage] damage 边界与残值清理均正确');
  },
};
