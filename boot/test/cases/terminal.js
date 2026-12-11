// boot/test/cases/terminal.js — 图形终端验收（ObjectUI 版）：
//   从 Workbench 应用卡启动 → 窗口上屏 → shell 跑在 pty 上 → 打字回显
//   → "+" 开新标签并切换 → tab strip / 内容底色像素校验。
//
// 终端输出仍被镜像到串口（session.rs 的 mirrored），所以字符断言不用靠像素猜字模。
const fs = require('fs');
const { Vm, noCrash, sleep } = require('../testlib');

const W = 1920;
const H = 1080;
const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / W)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / H)));

// Workbench 窗口 (560,260) 800x520，卡片区从内容左上 24 内边距开始：
// 第一张卡「终端」中心大致 (560+24+108, 260+52+24+40+67)。
const CARD_TERM_X = 560 + 24 + 108;
const CARD_TERM_Y = 260 + 28 + 52 + 24 + 40 + 88;

// terminal 窗口 (470,170) 980x620：自绘标签栏 34px，内容从 y=170+34+8 开始。
const WIN_X = 470;
// 内容区顶边：服务端标题栏 28px（Client 现在按 SSD 开窗）。
const WIN_Y = 170 + 28;
const TAB_H = 34;
const BODY_Y = WIN_Y + TAB_H + 8;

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
  return [buf[off], buf[off + 1], buf[off + 2]];
}

function need(label, got, want, tol = 12) {
  console.log(`[terminal] ${label} = (${got.join(',')}) 期望 (${want.join(',')})`);
  if (got.some((v, i) => Math.abs(v - want[i]) > tol)) {
    throw new Error(`${label} 期望 (${want.join(',')}) 实得 (${got.join(',')})`);
  }
}

async function waitSerial(vm, needle, timeout) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(150);
  }
  return false;
}

async function grab(vm, name) {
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

async function until(vm, name, fn, timeout = 15000) {
  const end = Date.now() + timeout;
  let lastErr = null;
  while (Date.now() < end) {
    try {
      const f = await grab(vm, name);
      fn(f);
      return f;
    } catch (e) {
      lastErr = e;
    }
    await sleep(500);
  }
  throw lastErr || new Error('timeout: ' + name);
}

async function click(vm, px, py) {
  await vm.mouseMove(absX(px), absY(py));
  await sleep(120);
  await vm.mouseButton(true);
  await sleep(200);
  await vm.mouseButton(false);
  await sleep(400);
}

module.exports = {
  name: 'terminal',
  desc: '图形终端（ObjectUI）：pty shell / 标签页 / tab strip 像素',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui', mem: '512M' });
    try {
      return await this._run(vm);
    } catch (e) {
      try { fs.writeFileSync('D:/formasrc/_terminal_serial.txt', vm.serial()); } catch (_) {}
      throw e;
    }
  },
  async _run(vm) {
    await vm.start();
    if (!(await waitSerial(vm, 'WORKBENCH READY', 150000))) throw new Error('Workbench 未就绪');
    console.log('[terminal] Workbench 就绪');
    await sleep(1500);

    // 从应用卡启动终端（Workbench 是图形壳，没有命令行）。
    await click(vm, CARD_TERM_X, CARD_TERM_Y);
    if (!(await waitSerial(vm, 'TERMINAL READY', 120000))) {
      console.log(vm.serial().split('\n').slice(-20).join('\n'));
      throw new Error('terminal 没有 ready');
    }
    if (!(await waitSerial(vm, '[terminal] spawn ok', 60000))) throw new Error('terminal 没有分配到 pty');
    console.log('[terminal] 窗口与 pty 就绪');
    await sleep(1500);

    // 点内容区把键盘归属钉死在终端上。
    vm.inputMode = 'hid';
    await click(vm, WIN_X + 200, BODY_Y + 120);
    await sleep(600);

    // ---- 1. shell 可交互 ----
    if (!(await waitSerial(vm, 'root@formaos', 60000))) throw new Error('shell 提示符没出现');
    await sleep(400);
    await vm.type('echo TERM_A');
    await vm.key('ret');
    if (!(await waitSerial(vm, '\nTERM_A\n', 90000))) {
      const ser = vm.serial();
      fs.writeFileSync('D:/formasrc/_terminal_serial.txt', ser);
      console.log('[terminal] 串口尾部:\n' + ser.split('\n').slice(-40).join('\n'));
      throw new Error('第一个标签的 shell 没有回显 TERM_A');
    }
    console.log('[terminal] 标签 1 shell 可交互');

    // ---- 2. 像素：标签栏 / 激活标签 / 内容底色 ----
    await sleep(800);
    await until(vm, '_terminal_ui.ppm', (f) => {
      // 标签栏底板 0x14161c，激活标签 0x1d2129，内容底 0x0e1014。
      need('tab bar(900,180)', ppmPixel(f, WIN_X + 900, WIN_Y + 8), [20, 22, 28]);
      need('active tab(500,184)', ppmPixel(f, WIN_X + 30, WIN_Y + 14), [29, 33, 41], 16);
      need('内容底(1000,600)', ppmPixel(f, WIN_X + 600, WIN_Y + 420), [14, 16, 20]);
      return f;
    });
    console.log('[terminal] tab strip / 内容底色正确');

    // ---- 3. "+" 开第二个标签并切回第一个 ----
    // "+" 按钮紧跟在第一个标签后。标签里现在带一枚图标（终端图标 + 标题 +
    // ×），标签宽度不再是固定 86，按钮中心从 WIN_X+110 右移到约 +130。
    // 所以横向扫几个位置，落在按钮上就开；扫完仍没反应再重来（HID 注入偶发丢事件）。
    // 串口是多个进程共写，`tab open n=2` 这一行会被别的进程的打印插进来
    // 甚至整行吞掉（实测见过 `tab open n=[terminal] child setsid=14`）。
    // 所以退一步用"第二个 pty 出现了"当证据：第一个标签是 pts1，新标签必然是 pts2。
    {
      let ok = false;
      const plusXs = [130, 120, 138, 112];
      for (let attempt = 0; attempt < plusXs.length && !ok; attempt++) {
        const base = vm.serial().length;
        await click(vm, WIN_X + plusXs[attempt], WIN_Y + 16);
        const end = Date.now() + 9000;
        while (Date.now() < end) {
          const tail = vm.serial().slice(base);
          if (tail.includes('[terminal] tab open n=2') || /pts2/.test(tail)) { ok = true; break; }
          await sleep(150);
        }
      }
      if (!ok) throw new Error('"+" 没有开新标签');
    }
    console.log('[terminal] 标签 2 已开');
    await sleep(1200);
    await click(vm, WIN_X + 200, BODY_Y + 120);
    await vm.type('echo TERM_B');
    await vm.key('ret');
    if (!(await waitSerial(vm, '\nTERM_B\n', 90000))) throw new Error('第二个标签的 shell 没有回显 TERM_B');
    console.log('[terminal] 标签 2 shell 可交互');

    await click(vm, WIN_X + 30, WIN_Y + 16);
    if (!(await waitSerial(vm, '[terminal] tab 1', 30000))) throw new Error('点击没有切回标签 1');
    console.log('[terminal] 点击切回标签 1');

    noCrash(vm);

    // ---- 4. 关闭框真的能关掉窗口 ----
    // 标题栏由 compd 画（SSD），关闭框在窗口右上 (w-16, 9) 起 10×10；
    // 点它 → compd 发 EV_CLOSE_REQUEST → 终端关窗退出 → compd 回收窗口。
    {
      const CX = WIN_X + 980 - 11;
      const CY = 170 + 14;
      await click(vm, CX, CY);
      // 判据是画面：终端窗口（含内容 surface）整块下线，露出下面的工作台
      // 背景（0x101014）。串口只确认关闭请求确实送到了（compd 发了
      // EV_CLOSE_REQUEST）。
      await until(vm, '_closed.ppm', (f) => {
        need('关闭框生效', ppmPixel(f, WIN_X + 400, WIN_Y + 200), [16, 16, 20], 8);
        return f;
      }, 20000);
      if (!vm.serial().includes('[compd] close-request')) throw new Error('关闭框没有命中（compd 没发 EV_CLOSE_REQUEST）');
      console.log('[terminal] 关闭框可关闭窗口');
    }

    try { fs.writeFileSync('D:/formasrc/_terminal_serial_ok.txt', vm.serial()); } catch (_) {}
    await vm.stop().catch(() => {});
    console.log('[terminal] PASS');
  },
};
