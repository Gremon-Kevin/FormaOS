// clipboard — 鼠标/键盘选区、内部剪贴板、指针与光标闪烁共存。
//
// clipdemo 在固定网格上画 SELECT-ME / KBDSEL2 并提供串口阶段标记:
//   READY   画布就绪
//   MOUSE   鼠标拖选松开后自动复制的文本
//   KBD     Shift+Right... + Ctrl+Shift+C 复制的结果
//   CURSOR  光标移到空白格并切成闪烁块(阶段 3)
//   DONE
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

function brightAt(ppm, x, y) {
  if (x < 0 || y < 0 || x >= ppm.w || y >= ppm.h) return false;
  const o = (y * ppm.w + x) * 3;
  return ppm.data[o] + ppm.data[o + 1] + ppm.data[o + 2] > 360;
}

function brightIn(ppm, x0, y0, w, h) {
  let n = 0;
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) if (brightAt(ppm, x0 + x, y0 + y)) n++;
  return n;
}

async function waitSerial(vm, mark, needle, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (vm.serial().slice(mark).includes(needle)) return true;
    await sleep(100);
  }
  return false;
}

module.exports = {
  name: 'clipboard',
  desc: '鼠标/键盘选区、自动复制、指针可见、光标闪烁共存',
  async run() {
    const vm = new Vm();
    await vm.start();
    const mark = vm.serial().length;
    await vm.line('clipdemo', { wait: false });
    assert(await waitSerial(vm, mark, 'CLIPDEMO: READY', 8000), 'clipdemo 未就绪');
    await sleep(600);

    // --- 鼠标拖选第 0 行 "SELECT-ME"(cell 18x34, margin 16)---
    // 第一次鼠标事件会按需加载字体/UCR;报表在环里排队,激活后按序处理。
    const y = absY(16 + 17);
    await vm.mouseMove(absX(16 + 9), y);
    await sleep(120);
    await vm.mouseButton(true);
    await sleep(120);
    for (const col of [1, 3, 5, 8]) {
      await vm.mouseMove(absX(16 + col * 18 + 9), y);
      await sleep(60);
    }
    await vm.mouseButton(false);
    await sleep(300);
    assert(
      await waitSerial(vm, mark, 'CLIPDEMO: MOUSE=[SELECT-ME]', 20000),
      '鼠标选区没有自动复制 SELECT-ME',
    );

    // --- 指针:UCR 已激活,移到空白处必须有箭头像素 ---
    await vm.mouseMove(absX(800), absY(600));
    await sleep(500);
    const ppm = await shot(vm, '_dbg_clip_ptr.ppm');
    const ptrInk = brightIn(ppm, 800, 600, 24, 36);
    assert(ptrInk > 10, `鼠标指针不可见（box ink=${ptrInk}）`);

    // --- 键盘选区:先取消鼠标选区,再 Shift+Right×7 + Ctrl+Shift+C ---
    const mark2 = vm.serial().length;
    vm.serialSock.write('\x1b[27;2u' + '\x1b[1;2C'.repeat(7) + '\x1b[99;6u');
    assert(
      await waitSerial(vm, mark2, 'CLIPDEMO: KBD=[KBDSEL2]', 12000),
      '键盘选区/复制失败（期望 KBDSEL2）',
    );

    // --- 阶段 3:指针仍在屏上,键盘光标必须继续闪烁 ---
    assert(await waitSerial(vm, mark, 'CLIPDEMO: CURSOR', 8000), '未进入光标阶段');
    await vm.mouseMove(absX(800), absY(600));
    let on = 0;
    let off = 0;
    let ptrSeen = 0;
    for (let i = 0; i < 6; i++) {
      await sleep(250);
      const p = await shot(vm, `_dbg_clip_cursor${i}.ppm`);
      // 光标格(row 12, col 5):margin 16, cell 18x34。
      const ink = brightIn(p, 16 + 5 * 18, 16 + 12 * 34, 18, 34);
      if (ink > 120) on++;
      else if (ink === 0) off++;
      if (brightIn(p, 800, 600, 24, 36) > 10) ptrSeen++;
    }
    assert(on > 0, '鼠标激活时键盘光标从未显示');
    assert(off > 0, '键盘光标没有闪烁（始终可见）');
    assert(ptrSeen > 0, '光标闪烁阶段鼠标指针消失');

    assert(await waitSerial(vm, mark, 'CLIPDEMO: DONE', 12000), 'clipdemo 未退出');
    noCrash(vm);
    console.log('CLIPBOARD: PASS');
    await vm.stop();
  },
};
