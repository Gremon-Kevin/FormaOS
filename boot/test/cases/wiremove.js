// boot/test/cases/wiremove.js — M2 收官：window::MOVE_REQUEST 真挪窗口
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
const DESKTOP = [32, 32, 40];

function expect(label, got, want) {
  const px = got.slice(0, 3);
  const bad = px.some((v, i) => Math.abs(v - want[i]) > 8);
  console.log(`[wiremove] ${label} = (${px.join(',')}) 期望 (${want.join(',')})`);
  if (bad) throw new Error(`${label} 期望 (${want.join(',')}) 实得 (${px.join(',')})`);
}

module.exports = {
  name: 'wiremove',
  desc: 'M2 window::MOVE_REQUEST：窗口整窗平移，旧位置还原桌面',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wiremove');
    await waitText(vm, 'WIRE MOVE: PASS', { timeout: 150000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE MOVE: PASS');

    const shot = await vm.screendump('_wiremove.ppm');
    await vm.stop().catch(() => {});
    if (!shot) throw new Error('screendump failed');

    // 原 (400,300) 200x200 已平移到 (800,500)
    expect('新位置(900,600)', ppmPixel(shot, 900, 600), MAGENTA);
    expect('新位置左上(810,510)', ppmPixel(shot, 810, 510), MAGENTA);
    // 旧区必须回到"桌面"，而不是残留窗口色。M4 起 GUI 目标里那一片是
    // Workbench 窗口底（0x101014）而不是 compd 的整屏底（0x202028）。
    const old = ppmPixel(shot, 450, 350);
    const isComdpBg = old.slice(0, 3).every((v, i) => Math.abs(v - DESKTOP[i]) <= 8);
    const isWorkbenchBg = old.slice(0, 3).every((v, i) => Math.abs(v - [16, 16, 20][i]) <= 8);
    console.log(`[wiremove] 旧位置(450,350) = (${old[0]},${old[1]},${old[2]})`);
    if (!isComdpBg && !isWorkbenchBg) {
      throw new Error(`旧位置(450,350) 没有还原成桌面: (${old[0]},${old[1]},${old[2]})`);
    }
    console.log('[wiremove] 窗口位移与旧区还原均正确');
  },
};
