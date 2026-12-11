// boot/test/cases/wirezorder.js — M2 第一段：重叠窗口按 z 序叠放，damage 只重合成
// 自己那块矩形。用例抓 QEMU 屏幕，逐点验证三层关系。
const fs = require('fs');
const path = require('path');
const { Vm, vgaHas, noCrash, waitText } = require('../testlib');

// 读 QEMU screendump 的 P6 PPM，返回 (x,y) 的 [r,g,b]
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
  const magic = token();
  if (magic !== 'P6') throw new Error('not a P6 ppm: ' + magic);
  const w = parseInt(token(), 10);
  const h = parseInt(token(), 10);
  const max = parseInt(token(), 10);
  if (max !== 255) throw new Error('unsupported maxval ' + max);
  let p = i + 1;
  while (buf[p] === 0x0d || buf[p] === 0x0a) p++;
  const off = p + (w * y + x) * 3;
  return [buf[off], buf[off + 1], buf[off + 2], w, h];
}

const MAGENTA = [255, 0, 255];
const GREEN = [0, 255, 0];

function expect(label, got, want) {
  const bad = got.slice(0, 3).some((v, i) => Math.abs(v - want[i]) > 8);
  console.log(`[wirezorder] ${label} = (${got[0]},${got[1]},${got[2]})`);
  if (bad) throw new Error(`${label} 期望 (${want.join(',')}) 实得 (${got.slice(0, 3).join(',')})`);
}

module.exports = {
  name: 'wirezorder',
  desc: 'M2 z 序 + damage：底层窗口重提交不得覆盖上层窗口',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wirezorder');
    await waitText(vm, 'WIRE ZORDER PARENT', { timeout: 150000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE ZORDER: PASS');
    vgaHas(g, 'WIRE ZORDER CHILD: PASS');

    const shot = await vm.screendump('_wirezorder.ppm');
    await vm.stop().catch(() => {});
    if (!shot) throw new Error('screendump failed');

    // A(400,300,200x200) 洋红在下，B(500,400,200x200) 绿在上，重叠 100x100。
    const pts = [
      ['A 独占区(450,350)', 450, 350, MAGENTA],
      ['重叠区(550,450)', 550, 450, GREEN],
      ['B 独占区(650,550)', 650, 550, GREEN],
      ['重叠区左下(510,410)', 510, 410, GREEN],
    ];
    const got = pts.map(([label, x, y, want]) => {
      const px = ppmPixel(shot, x, y);
      console.log(`[wirezorder] ${label} = (${px[0]},${px[1]},${px[2]}) 期望 (${want.join(',')})`);
      return [label, px, want];
    });
    for (const [label, px, want] of got) expect(label, px, want);
    // 接管时整屏铺了桌面底色（0x202028）；M4 起 GUI 目标有 Workbench 窗口
    // （0x101014）覆盖中区，这里两种都接受，但必须**不是**窗口色（洋红/绿）。
    const bg = ppmPixel(shot, 720, 340);
    console.log(`[wirezorder] 桌面(720,340) = (${bg[0]},${bg[1]},${bg[2]})`);
    const compdBg = bg.slice(0, 3).every((v, i) => Math.abs(v - [32, 32, 40][i]) <= 8);
    const workbenchBg = bg.slice(0, 3).every((v, i) => Math.abs(v - [16, 16, 20][i]) <= 8);
    if (!compdBg && !workbenchBg) {
      throw new Error(`桌面底色不对: (${bg[0]},${bg[1]},${bg[2]})，期望 compd(32,32,40) 或 Workbench(16,16,20)`);
    }

    console.log('[wirezorder] z 序与 damage 均正确');
  },
};
