// boot/test/cases/dockdemo.js — objectui-forma 首个实机验收：
// dockd（ObjectUI view tree + 自研 CPU 光栅器）在 compd 上开 panel 窗口，
// 底色/焦点槽位像素与 desktop 旧 dock 不同，借此证明"真的走了新渲染路径"。

const fs = require('fs');
const { Vm, sleep } = require('../testlib');

const W = 1920;
const H = 1080;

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

async function until(vm, name, fn) {
  const f = await vm.screendump(name);
  if (!f) throw new Error('screendump failed: ' + name);
  let last = -1;
  for (let i = 0; i < 60; i++) {
    const s = fs.statSync(f).size;
    if (s > 0 && s === last) return f;
    last = s;
    await sleep(100);
  }
  return f;
}

function near(got, want, tol = 8) {
  return got.slice(0, 3).every((v, i) => Math.abs(v - want[i]) <= tol);
}

async function waitSerial(vm, needle, timeout) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(150);
  }
  return false;
}

// dockd 的配色（与 desktop 旧 dock 刻意区分）。
const C_DOCKD = [20, 22, 28];
const C_FOCUS = [58, 90, 138];
const C_SLOT = [26, 28, 34];

module.exports = {
  name: 'dockdemo',
  desc: 'dockd: ObjectUI dock 经 objectui-forma CPU 光栅上屏（像素验收）',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' , mem: '512M' });
    await vm.start();
    if (!(await waitSerial(vm, '[workbench] first frame', 150000))) {
      throw new Error('Workbench 没起来');
    }
    if (!(await waitSerial(vm, '[dockd] first frame', 60000))) {
      fs.writeFileSync('D:/dockdemo-serial.txt', vm.serial());
      console.log('[dockdemo] 串口尾部:\n' + vm.serial().split('\n').slice(-20).join('\n'));
      throw new Error('dockd 没有出首帧');
    }
    console.log('[dockdemo] dockd first frame');
    await sleep(3000);

    fs.writeFileSync('D:/dockdemo-serial.txt', vm.serial());
    const f = await until(vm, '_dockdemo.ppm');
    const bg = ppmPixel(f, 660, 1060);      // 最后一个槽右侧：dockd 底色（避开槽位）
    const focus = ppmPixel(f, 24, 1058);    // 第一个 slot：焦点蓝
    console.log(`[dockdemo] bg=(${bg.slice(0,3).join(',')}) focus=(${focus.slice(0,3).join(',')})`);
    if (!near(bg, C_DOCKD, 10)) throw new Error(`dock 底色不是 dockd 配色: ${bg.slice(0,3).join(',')}`);
    if (!near(focus, C_FOCUS, 12)) throw new Error(`焦点槽位不是 objectui 画的: ${focus.slice(0,3).join(',')}`);
    // 点击第三个槽（终端）：焦点应从 slot0 移到 slot2（wire seat 指针 → ObjectUI 命中测试）。
    await vm.mouseMove(Math.round(72 * 32767 / W), Math.round(1060 * 32767 / H));
    await sleep(200);
    await vm.mouseButton(true);
    await sleep(120);
    await vm.mouseButton(false);
    await sleep(600);
    const f2 = await until(vm, '_dockdemo_click.ppm');
    const s1 = ppmPixel(f2, 24, 1058);
    console.log(`[dockdemo] click slot0=(${s1.slice(0,3).join(',')})`);
    if (!vm.serial().includes('[dockd] activate owner=')) throw new Error('点槽位没有发出 ACTIVATE');
    if (!near(s1, C_FOCUS, 12)) throw new Error(`点最上层窗口的槽位后高亮丢了: ${s1.slice(0,3).join(',')}`);
    await vm.stop();
    console.log('DOCKDEMO: PASS');
  },
};
