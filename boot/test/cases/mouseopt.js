// mouseopt — 鼠标开关(默认开启,用户可关闭)。
// 关闭时 usbmouse 报表被丢弃、指针不绘制;重新开启后指针立即恢复。
// 指针位置选在文本网格之外(右下),同时验证"全屏指针"。
const fs = require('fs');
const path = require('path');
const { Vm, noCrash, sleep, assert } = require('../testlib');

const W = 1920;
const H = 1080;
const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / W)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / H)));

function readPPM(file) {
  const buf = fs.readFileSync(file);
  let i = 0;
  const tok = () => {
    while (i < buf.length && /\s/.test(String.fromCharCode(buf[i]))) i++;
    let s = '';
    while (i < buf.length && !/\s/.test(String.fromCharCode(buf[i]))) s += String.fromCharCode(buf[i++]);
    return s;
  };
  if (tok() !== 'P6') throw new Error('不是 P6 PPM: ' + file);
  const w = parseInt(tok(), 10);
  const h = parseInt(tok(), 10);
  parseInt(tok(), 10);
  i++;
  return { w, h, data: buf.subarray(i) };
}

async function shot(vm, name) {
  const file = path.join(__dirname, '..', name).replace(/\\/g, '/');
  try { fs.unlinkSync(file); } catch {}
  const p = await vm.screendump(name);
  await sleep(200);
  if (!p) throw new Error('screendump 失败: ' + name);
  return readPPM(p);
}

function brightIn(ppm, x0, y0, w, h) {
  let n = 0;
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const px = x0 + x;
    const py = y0 + y;
    if (px < 0 || py < 0 || px >= ppm.w || py >= ppm.h) continue;
    const o = (py * ppm.w + px) * 3;
    if (ppm.data[o] + ppm.data[o + 1] + ppm.data[o + 2] > 360) n++;
  }
  return n;
}

const A = { x: 1700, y: 1000 };
const B = { x: 1600, y: 900 };

module.exports = {
  name: 'mouseopt',
  desc: '鼠标开关:关闭不画指针,开启后全屏指针恢复',
  async run() {
    const vm = new Vm();
    await vm.start();
    // 非 ASCII 输出会触发 UCR 接管;指针只在渲染器接管后存在。
    await vm.line('echo MOUSE-UCR-█');

    // 等 UCR 接管 + 指针出现(字体加载可能耗时)。
    let seen = 0;
    for (let i = 0; i < 40; i++) {
      await vm.mouseMove(absX(A.x), absY(A.y));
      await sleep(400);
      const p = await shot(vm, '_dbg_mouse_wait.ppm');
      seen = brightIn(p, A.x, A.y, 24, 36);
      if (seen > 20) break;
    }
    assert(seen > 20, `鼠标指针始终不可见(${seen})`);

    // --- 关闭鼠标:旧指针必须被擦除,新位置也不画 ---
    await vm.line('mouse off');
    await sleep(1000);
    await vm.mouseMove(absX(B.x), absY(B.y));
    await sleep(600);
    const off = await shot(vm, '_dbg_mouse_off.ppm');
    assert(brightIn(off, A.x, A.y, 24, 36) === 0, 'mouse off 后旧指针未擦除');
    const offInk = brightIn(off, B.x, B.y, 24, 36);
    assert(offInk === 0, `mouse off 后仍有指针像素(${offInk})`);

    // --- 重新开启:指针恢复到同一位置 ---
    await vm.line('mouse on');
    await sleep(1000);
    await vm.mouseMove(absX(A.x), absY(A.y));
    await sleep(600);
    const on = await shot(vm, '_dbg_mouse_on.ppm');
    assert(brightIn(on, B.x, B.y, 24, 36) === 0, 'mouse on 后旧位置残留指针');
    const onInk = brightIn(on, A.x, A.y, 24, 36);
    assert(onInk > 20, `mouse on 后指针未出现(${onInk})`);

    await vm.line('mouse'); // 应输出 mouse: on
    noCrash(vm);
    console.log('MOUSEOPT: PASS');
    await vm.stop();
  },
};
