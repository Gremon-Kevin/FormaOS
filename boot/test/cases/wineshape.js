// boot/test/cases/wineshape.js — V5 合成语义：客户端 alpha 裁形（圆角）+
// compd 侧窗口阴影。客户端交一块圆角 alpha 内容的 surface，抓屏验证：
//   · 圆角外不得出现内容色（alpha_cut 生效）；
//   · 窗口外侧必须被阴影压暗（阴影贴图生效）；
//   · 远离窗口的桌面底色不受影响（阴影不会泄漏到整屏）。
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

const ORANGE = [255, 136, 0];
const DESKTOP = [32, 32, 40];

function luma(px) { return px[0] * 0.299 + px[1] * 0.587 + px[2] * 0.114; }

module.exports = {
  name: 'wineshape',
  desc: 'V5：客户端 alpha 圆角裁形 + compd 窗口阴影',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wineshape');
    await waitText(vm, 'WINESHAPE PASS', { timeout: 150000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WINESHAPE PASS');
    if (!vm.serial().includes('shadow texture')) throw new Error('串口没有 shadow texture 日志：阴影没生成');

    const shot = await vm.screendump('_wineshape.ppm');
    await vm.stop().catch(() => {});
    if (!shot) throw new Error('screendump failed');

    // 窗口 320x160 @ (60,900)，圆角半径 24（刻意放在 Workbench 窗口外的干净桌面，
    // 免得取样点落到桌面自己的内容上）。
    const center = ppmPixel(shot, 220, 980);
    console.log(`[wineshape] 中心(220,980) = (${center.slice(0, 3).join(',')})`);
    if (center.slice(0, 3).some((v, i) => Math.abs(v - ORANGE[i]) > 10)) {
      throw new Error(`窗口内容色不对: ${center.slice(0, 3).join(',')}，期望 ${ORANGE.join(',')}`);
    }

    // 上边中点仍在形状内（圆角只切四个角）。
    const topMid = ppmPixel(shot, 220, 903);
    console.log(`[wineshape] 上边中点(220,903) = (${topMid.slice(0, 3).join(',')})`);
    if (topMid.slice(0, 3).some((v, i) => Math.abs(v - ORANGE[i]) > 10)) {
      throw new Error(`形状内部被误裁: ${topMid.slice(0, 3).join(',')}`);
    }

    // 左上角必须在形状外：不得是内容色。判据用"橙"的实质特征（红高、绿中），
    // 不能逐通道比距离——橙的蓝通道接近 0，暗背景的蓝通道也接近 0。
    const corner = ppmPixel(shot, 63, 903);
    console.log(`[wineshape] 左上角(63,903) = (${corner.slice(0, 3).join(',')})`);
    if (corner[0] > 150 && corner[1] > 80) {
      throw new Error(`圆角外仍是内容色 (${corner.slice(0, 3).join(',')})：alpha_cut 没生效`);
    }

    // 窗口下沿外侧：阴影落影方向（DROP）在这一侧最明显，必须压暗桌面底色。
    const shadow = ppmPixel(shot, 220, 1064);
    console.log(`[wineshape] 下侧阴影(220,1064) = (${shadow.slice(0, 3).join(',')})`);
    if (!(luma(shadow) < luma(DESKTOP) - 8)) {
      throw new Error(`阴影不存在或过弱: (${shadow.slice(0, 3).join(',')})，桌面 (${DESKTOP.join(',')})`);
    }

    // 远离窗口的桌面底色不受影响。
    const far = ppmPixel(shot, 1000, 950);
    console.log(`[wineshape] 远桌面(1000,950) = (${far.slice(0, 3).join(',')})`);
    if (far.slice(0, 3).some((v, i) => Math.abs(v - DESKTOP[i]) > 10)) {
      throw new Error(`阴影泄漏到远处桌面: (${far.slice(0, 3).join(',')})`);
    }

    console.log('[wineshape] alpha 裁形与窗口阴影均正确');
  },
};
