// boot/test/cases/wireinput.js — M3：seat 指针/键盘事件 + 软件指针
const fs = require('fs');
const { Vm, vgaHas, noCrash } = require('../testlib');
const { sleep } = require('../testlib');

const W = 1920;
const H = 1080;
const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / W)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / H)));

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

async function waitSerial(vm, needle, timeout) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(150);
  }
  return false;
}

module.exports = {
  name: 'wireinput',
  desc: 'M3 seat：指针 enter/motion/button + 键盘 scancode 到客户端，软件指针上屏',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wireinput');

    if (!(await waitSerial(vm, 'WIRE INPUT READY', 120000))) {
      console.log('[wireinput] 串口尾部:\n' + vm.serial().split('\n').slice(-12).join('\n'));
      throw new Error('wireinput 没有进入 READY');
    }
    console.log('[wireinput] 客户端已注册 seat');

    // 指针移进窗口（窗口 400,300 300x240）
    await vm.mouseMove(absX(500), absY(400));
    await sleep(500);
    await vm.mouseMove(absX(520), absY(420));
    await sleep(500);
    await vm.mouseButton(true);
    await sleep(300);
    // 按住拖动：合成单指流要有 DOWN → MOTION → UP
    await vm.mouseMove(absX(540), absY(440));
    await sleep(400);
    await vm.mouseButton(false);
    await sleep(300);

    // 键盘：HID 通路（QMP send-key → usb-kbd → 内核原始 scancode 队列）
    vm.inputMode = 'hid';
    await vm.key('a');
    vm.inputMode = 'serial';

    if (!(await waitSerial(vm, 'WIRE INPUT: PASS', 60000))) {
      const lines = vm.serial().split('\n');
      console.log('[wireinput] compd 相关:\n' + lines.filter((l) => l.includes('[compd]')).slice(-20).join('\n'));
      console.log('[wireinput] 客户端输出:\n' + lines.filter((l) => l.includes('[wireinput]')).slice(-20).join('\n'));
      console.log('[wireinput] 串口尾部:\n' + lines.slice(-16).join('\n'));
      throw new Error('客户端没收到完整 seat 事件');
    }

    const shot = await vm.screendump('_wireinput.ppm');
    await vm.stop().catch(() => {});
    if (shot) {
      // 指针最后停在 (540,440)（按住拖动到那里再松手）；12×12 精灵只有黑白两色，
      // 窗口是青色，所以在 16×16 邻域里找任一黑/白像素即可证明指针上屏。
      const px = ppmPixel(shot, 544, 444);
      console.log(`[wireinput] 邻域采样(544,444) = (${px[0]},${px[1]},${px[2]})`);
      let found = false;
      for (let dy = -6; dy <= 8 && !found; dy++) {
        for (let dx = -6; dx <= 8 && !found; dx++) {
          const p = ppmPixel(shot, 540 + dx, 440 + dy);
          const black = p[0] < 10 && p[1] < 10 && p[2] < 10;
          const white = p[0] > 245 && p[1] > 245 && p[2] > 245;
          if (black || white) {
            console.log(`[wireinput] 指针像素 (${540 + dx},${440 + dy}) = (${p[0]},${p[1]},${p[2]})`);
            found = true;
          }
        }
      }
      if (!found) throw new Error('软件指针没有上屏（16×16 邻域内没有黑白像素）');
    }
    console.log('[wireinput] seat 事件链与软件指针均正确');
  },
};
