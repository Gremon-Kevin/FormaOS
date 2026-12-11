// boot/test/cases/termsettings.js — 终端外观设置验收：
//   字体 / 字号 / 背景 三项都走「按钮 + 可下拉列表栏」两条通道，然后
//   保存到配置文件 → 终端里 cat 核对 → 关窗重开（新进程）按保存值加载。
//
// 面板由 src/view.oui（ObjectUI DSL）声明。下面的几何照实际截图量出：
//   面板 x 1140..1440 / y 241..416（列表收起时）
//   字体行 y 279..302（中心 291）、字号行 311..334（323）、背景行 343..366（355）
//   保存按钮 y 375..404（中心 390）
//   下拉项 30 高、行距 31；展开后第一项中心 = 该行中心 + 34
// HID 注入偶发丢事件，所以点不中时小范围补点。
const fs = require('fs');
const { Vm, noCrash, sleep } = require('../testlib');

const W = 1920;
const H = 1080;
const absX = (px) => Math.max(0, Math.min(32767, Math.round((px * 32767) / W)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round((py * 32767) / H)));

const CARD_TERM_X = 560 + 24 + 108;
const CARD_TERM_Y = 260 + 28 + 52 + 24 + 40 + 88;

const WIN_X = 470;
const WIN_Y = 170 + 28; // 内容 surface（SSD 标题栏 28）
const TAB_H = 34;
const BODY_Y = WIN_Y + TAB_H + 8;

const GEAR_X = WIN_X + 980 - 30;
const GEAR_Y = WIN_Y + 17;

const PANEL_L = WIN_X + 980 - 10 - 300; // 面板左边 1140
const PANEL_T = WIN_Y + 42; // 面板上边 240

const ROW_FONT_Y = 291;
const ROW_SIZE_Y = 323;
const ROW_BG_Y = 355;
const SAVE_Y = 390;

const BTN_MINUS_X = PANEL_L + 12 + 40 + 6 + 14; // 1212
const BTN_PLUS_X = PANEL_L + 288 - 14; // 1414
const HEAD_X = PANEL_L + 173; // 下拉框头中心（1313）
const SAVE_X = PANEL_L + 36;
const LIST_DY = 34; // 行中心 → 第一项中心
const LIST_STEP = 31; // 项行距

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
  // 头部长度各家不一（本机 vm.screendump 写出 17 字节），按像素区总长反推
  // 数据起点，避免通道错位（错位会把 #191c24 读成 (36,25,28)）。
  const p = buf.length - w * h * 3;
  const off = p + (w * y + x) * 3;
  return [buf[off], buf[off + 1], buf[off + 2]];
}

function near(got, want, tol = 10) {
  return got.every((v, i) => Math.abs(v - want[i]) <= tol);
}

/** 两块同尺寸 PPM 在 (x,y,w,h) 区域内的不同像素数（判"列表有没有滚动"）。 */
function blockDiff(fa, fb, x, y, w, h) {
  const a = fs.readFileSync(fa);
  const b = fs.readFileSync(fb);
  const head = (buf) => {
    let i = 0;
    const token = () => {
      while (buf[i] === 0x23) { while (buf[i] !== 0x0a) i++; i++; }
      while (buf[i] === 0x20 || buf[i] === 0x0a || buf[i] === 0x0d || buf[i] === 0x09) i++;
      let s = '';
      while (i < buf.length && !/[\s]/.test(String.fromCharCode(buf[i]))) s += String.fromCharCode(buf[i++]);
      return s;
    };
    if (token() !== 'P6') throw new Error('not a P6 ppm');
    const iw = parseInt(token(), 10);
    const ih = parseInt(token(), 10);
    return { iw, ih, base: buf.length - iw * ih * 3 };
  };
  const ha = head(a);
  const hb = head(b);
  if (ha.iw !== hb.iw || ha.ih !== hb.ih) throw new Error('ppm 尺寸不一致');
  let n = 0;
  for (let yy = y; yy < y + h; yy++) {
    for (let xx = x; xx < x + w; xx++) {
      const oa = ha.base + (ha.iw * yy + xx) * 3;
      const ob = hb.base + (hb.iw * yy + xx) * 3;
      if (a[oa] !== b[ob] || a[oa + 1] !== b[ob + 1] || a[oa + 2] !== b[ob + 2]) n++;
    }
  }
  return n;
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

async function click(vm, px, py) {
  await vm.mouseMove(absX(px), absY(py));
  await sleep(120);
  await vm.mouseButton(true);
  await sleep(200);
  await vm.mouseButton(false);
  await sleep(400);
}

/** 点一下并等串口出现证据；没出现就在 ±10px 内补点（HID 注入偶发丢事件）。 */
async function clickUntil(vm, px, py, needle, label) {
  for (const dy of [0, -10, 10]) {
    for (const dx of [0, -10, 10]) {
      // 只看**本次点击之后**新增的串口输出：整段缓冲里可能有上次运行留下的
      // 同一行（配置持久化在 disk.img 里），那会让断言空转通过。
      const base = vm.serial().length;
      await click(vm, px + dx, py + dy);
      const end = Date.now() + 3000;
      while (Date.now() < end) {
        if (vm.serial().slice(base).includes(needle)) return;
        await sleep(150);
      }
    }
  }
  throw new Error(`${label}: 点了 (${px},${py}) 附近仍没有 "${needle}"`);
}

module.exports = {
  name: 'termsettings',
  desc: '终端外观设置：字体/字号/背景（按钮 + 下拉列表栏）+ 配置文件持久化',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui', mem: '1G' });
    try {
      return await this._run(vm);
    } catch (e) {
      try { fs.writeFileSync('D:/formasrc/_termsettings_serial.txt', vm.serial()); } catch (_) {}
      throw e;
    }
  },
  async _run(vm) {
    await vm.start();
    if (!(await waitSerial(vm, 'WORKBENCH READY', 150000))) throw new Error('Workbench 未就绪');
    await sleep(1500);
    await click(vm, CARD_TERM_X, CARD_TERM_Y);
    if (!(await waitSerial(vm, 'TERMINAL READY', 120000))) throw new Error('terminal 没有 ready');
    if (!(await waitSerial(vm, '[terminal] spawn ok', 60000))) throw new Error('terminal 没有 pty');
    await sleep(1200);

    // ---- 0. 字体表只应列出镜像里真实存在的家族 ----
    // 串口是多进程共用的行通道，长行可能被插进别的输出；只认格式完整的行
    // （`fonts=[...]` 里不许出现别的方括号），否则等下一份（启动会连打三次）。
    if (!(await waitSerial(vm, '[terminal] fonts=', 20000))) throw new Error('没有字体表日志');
    let line = '';
    {
      const end = Date.now() + 12000;
      while (Date.now() < end) {
        const ok = vm
          .serial()
          .split('\n')
          .filter((l) => /\[terminal\] fonts=\[[^\[\]]*\]/.test(l))
          .pop();
        if (ok) {
          line = ok;
          break;
        }
        await sleep(200);
      }
    }
    if (!line) throw new Error('字体表日志被串口其它进程打断（没有完整行）');
    console.log('[termsettings] ' + line);
    if (!line.includes('Maple Mono NF')) throw new Error('字体表里没有 Maple Mono NF');
    if (!line.includes('Noto Sans Mono CJK SC')) throw new Error('字体表里没有 Noto CJK');
    if (line.includes('Arial') || line.includes('Helvetica') || line.includes('Ubuntu')) {
      throw new Error('字体表混进了 gpui 的 fallback 名字: ' + line);
    }
    console.log('[termsettings] 字体表干净');

    vm.inputMode = 'hid';
    await click(vm, WIN_X + 200, BODY_Y + 120);
    if (!(await waitSerial(vm, 'root@formaos', 60000))) throw new Error('shell 提示符没出现');

    // ---- 1. 打开设置面板（.oui 视图） ----
    await click(vm, GEAR_X, GEAR_Y);
    await sleep(600);
    {
      const f = await grab(vm, '_ts_panel.ppm');
      const panel = ppmPixel(f, PANEL_L + 270, PANEL_T + 10);
      console.log(`[termsettings] 面板底色=(${panel}) 期望 (25,28,36)`);
      if (!near(panel, [25, 28, 36])) throw new Error('设置面板没打开（右上角不是面板底色）');
    }
    console.log('[termsettings] 设置面板已打开（.oui）');

    // ---- 2. 字号：按钮 + （13 → 14）----
    await clickUntil(vm, BTN_PLUS_X, ROW_SIZE_Y, 'size=14', '字号 + 按钮');
    console.log('[termsettings] 字号按钮 + → 14');

    // ---- 3. 字体：下拉列表栏 → Maple Mono NF ----
    await click(vm, HEAD_X, ROW_FONT_Y);
    await sleep(500);
    {
      const f = await grab(vm, '_ts_fontlist.ppm');
      // 展开后第一项（当前选中 Lilex）应是高亮底色，说明下拉确实展开了
      const p = ppmPixel(f, HEAD_X, ROW_FONT_Y + LIST_DY);
      console.log(`[termsettings] 字体下拉首项底色=(${p}) 期望 (43,58,85)`);
      if (!near(p, [43, 58, 85], 14)) throw new Error('字体下拉列表没有展开');
      // 列表右边界不许越过选框右边界：选框右侧那一列必须是面板底色
      const gapx = PANEL_L + 288 - 34; // 1406：选框右端与 + 键之间
      const out = ppmPixel(f, gapx, ROW_FONT_Y + LIST_DY + 6);
      console.log(`[termsettings] 列表右外侧=(${out}) 期望面板底色 (25,28,36)`);
      if (!near(out, [25, 28, 36], 10)) throw new Error('下拉列表宽度超过了选框宽度');
    }
    // 第 2 项 = Maple Mono NF（下标 1）
    await clickUntil(vm, HEAD_X, ROW_FONT_Y + LIST_DY + LIST_STEP, 'font=Maple Mono NF', '字体列表');
    console.log('[termsettings] 字体下拉 → Maple Mono NF');
    await sleep(400);
    {
      // 选完应自动收起：面板回到三行紧凑布局，字体行头显示新字体
      const f = await grab(vm, '_ts_font.ppm');
      const closed = ppmPixel(f, HEAD_X, ROW_FONT_Y + LIST_DY);
      if (near(closed, [43, 58, 85], 14)) throw new Error('点选后下拉列表没有收起');
    }

    // ---- 4. 字号：按钮 - / + 往返（13 → 14）----
    await clickUntil(vm, BTN_MINUS_X, ROW_SIZE_Y, 'size=13', '字号 - 按钮');
    await clickUntil(vm, BTN_PLUS_X, ROW_SIZE_Y, 'size=14', '字号 + 按钮');
    console.log('[termsettings] 字号按钮 - / + 往返 → 14');

    // ---- 4b. 字号下拉：8 档 > 可见高度，必须能滚动 ----
    await click(vm, HEAD_X, ROW_SIZE_Y);
    await sleep(500);
    const before = await grab(vm, '_ts_sizelist.ppm');
    await vm.mouseMove(absX(HEAD_X), absY(ROW_SIZE_Y + 60));
    await sleep(120);
    await vm.mouseWheel('down', 4);
    await sleep(500);
    const after = await grab(vm, '_ts_sizescroll.ppm');
    const changed = blockDiff(before, after, HEAD_X - 60, ROW_SIZE_Y + 14, 120, 130);
    console.log(`[termsettings] 滚动后列表区变化像素=${changed}`);
    if (changed < 30) throw new Error('下拉列表没有滚动（overflow-y 未生效）');
    console.log('[termsettings] 字号下拉列表可滚动');
    await click(vm, HEAD_X, ROW_SIZE_Y); // 收起
    await sleep(400);

    // ---- 5. 背景：下拉列表栏 → 深蓝 ----
    await click(vm, HEAD_X, ROW_BG_Y);
    await sleep(500);
    await clickUntil(vm, HEAD_X, ROW_BG_Y + LIST_DY + LIST_STEP, 'bg=0x0b1220', '背景列表');
    {
      const f = await grab(vm, '_ts_bg.ppm');
      const bg = ppmPixel(f, WIN_X + 600, WIN_Y + 420);
      console.log(`[termsettings] 内容底色=(${bg}) 期望 (11,18,32)`);
      if (!near(bg, [11, 18, 32])) throw new Error('背景色没有跟着变');
    }
    console.log('[termsettings] 背景下拉 → 深蓝');

    // ---- 6. 保存 ----
    await clickUntil(vm, SAVE_X, SAVE_Y, '[terminal] settings saved', '保存');
    console.log('[termsettings] 配置已保存');

    // ---- 7. 配置文件内容（在终端里 cat 出来）----
    await click(vm, GEAR_X, GEAR_Y); // 收起面板
    await sleep(400);
    await click(vm, WIN_X + 200, BODY_Y + 120);
    await sleep(500);
    await vm.type('cat .config/terminal/settings.conf');
    await vm.key('ret');
    if (!(await waitSerial(vm, 'size = 14', 60000))) throw new Error('配置文件里没有 size = 14');
    const ser = vm.serial();
    for (const probe of ['font = Maple Mono NF', 'bg = 0x0b1220']) {
      if (!ser.includes(probe)) throw new Error(`配置文件里没有 "${probe}"`);
    }
    console.log('[termsettings] 配置文件内容正确');

    // ---- 8. 关窗重开：新进程按保存的值加载 ----
    await click(vm, WIN_X + 980 - 11, 170 + 14);
    await sleep(1500);
    await click(vm, CARD_TERM_X, CARD_TERM_Y);
    if (!(await waitSerial(vm, '[terminal] settings loaded', 120000))) throw new Error('重开后没有读到配置');
    const loadLine = vm.serial().split('\n').filter((l) => l.includes('[terminal] settings loaded')).pop();
    console.log('[termsettings] ' + loadLine);
    if (!loadLine.includes('font=Maple Mono NF') || !loadLine.includes('size=14') || !loadLine.includes('bg=0x0b1220')) {
      throw new Error('重开后没有按保存的值加载: ' + loadLine);
    }
    if (!loadLine.includes('/.config/terminal/settings.conf')) throw new Error('配置路径不对: ' + loadLine);
    console.log('[termsettings] 重启后按保存值加载');

    // ---- 9. 收尾：删掉配置，别把改过的外观留在镜像里影响其它用例 ----
    vm.inputMode = 'hid';
    await sleep(1000);
    await click(vm, WIN_X + 200, BODY_Y + 120);
    await sleep(400);
    await vm.type('rm -f .config/terminal/settings.conf');
    await vm.key('ret');
    await waitSerial(vm, '.config/terminal/settings.conf', 30000);
    await sleep(600);

    noCrash(vm);
    await vm.stop().catch(() => {});
    console.log('TERMSETTINGS: PASS');
    console.log('[termsettings] PASS');
  },
};
