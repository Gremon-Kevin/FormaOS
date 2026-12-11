// boot/test/cases/winshell.js — W-a/W-b/W-c 实机验收：
//   交互式 WM（标题栏拖动 / 边框缩放 / 关闭按钮 → EV_CLOSE_REQUEST / 双击忽略）
//   外壳（dock 列出窗口 + 点击 ACTIVATE + Alt-Tab 切换）
//   会话锁（sessiond 建 role=lock 全屏窗，Enter 解锁）
//
// 对端程序 tests/winhold：SSD toplevel (200,200,400,300)，内容区纯色，
// 收到 EV_CONFIGURE 就打印一行，收到 EV_CLOSE_REQUEST 打印 WINHOLD CLOSE 后退出。
const fs = require('fs');
const { Vm, noCrash } = require('../testlib');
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

const C_DOCK = [20, 20, 24];
const C_SLOT = [36, 36, 44];
const C_SLOT_FOCUS = [76, 76, 90];
const C_LOCK = [8, 10, 14];
const CONTENT = [32, 96, 48];
const BAR_FOCUS = [56, 56, 66];

function need(label, got, want, tol = 10) {
  console.log(`[winshell] ${label} = (${got.slice(0, 3).join(',')}) 期望 (${want.join(',')})`);
  if (got.slice(0, 3).some((v, i) => Math.abs(v - want[i]) > tol)) {
    throw new Error(`${label} 期望 (${want.join(',')}) 实得 (${got.slice(0, 3).join(',')})`);
  }
}

// 槽位底色可能是 idle / focused 两种之一（新窗是否拿焦点取决于 compd 策略），
// 只要求落在两者之一，且**不能**是 dock 底色。
function needSlot(label, got, tol = 10) {
  console.log(`[winshell] ${label} = (${got.slice(0, 3).join(',')}) 期望 slot/idle 或 slot/focus`);
  for (const want of [C_SLOT, C_SLOT_FOCUS]) {
    if (got.slice(0, 3).every((v, i) => Math.abs(v - want[i]) <= tol)) return;
  }
  throw new Error(`${label} 既不是 idle 也不是 focus 槽位色（实得 ${got.slice(0, 3).join(',')}）`);
}

async function waitSerial(vm, needle, timeout) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(150);
  }
  return false;
}

async function waitCount(vm, needle, n, timeout) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    const c = vm.serial().split(needle).length - 1;
    if (c >= n) return true;
    await sleep(150);
  }
  return false;
}

async function drag(vm, from, to, steps = 6) {
  await vm.mouseMove(absX(from[0]), absY(from[1]));
  await sleep(400);
  await vm.mouseButton(true);
    await sleep(300);
  for (let i = 1; i <= steps; i++) {
    const x = from[0] + (to[0] - from[0]) * i / steps;
    const y = from[1] + (to[1] - from[1]) * i / steps;
    await vm.mouseMove(absX(x), absY(y));
    await sleep(150);
  }
  await sleep(250);
  await vm.mouseButton(false);
  await sleep(400);
}

async function click(vm, at) {
  await vm.mouseMove(absX(at[0]), absY(at[1]));
  await sleep(350);
  await vm.mouseButton(true);
  await sleep(200);
  await vm.mouseButton(false);
  await sleep(400);
}

async function grab(vm, name) {
  const f = await vm.screendump(name);
  if (!f) throw new Error('screendump failed: ' + name);
  // QMP 的 screendump 是异步落盘：文件一出现就读会读到半截（not a P6 ppm）。
  let last = -1;
  for (let i = 0; i < 60; i++) {
    const s = fs.statSync(f).size;
    if (s > 0 && s === last) return f;
    last = s;
    await sleep(100);
  }
  return f;
}

  // 串口过滤输出，失败时定位用。
  const dump = (vm) => {
    const lines = (vm.serial() || '').split('\n')
      .filter(l => /dock|compd|WINHOLD|sessiond|workbench/.test(l));
    console.log('[winshell] serial:\n' + lines.slice(-20).join('\n'));
  };

// 指针是 0x7FFF 归一化的，px↔abs 往返会差 1px；几何断言用区间而不是等值。
async function waitConf(vm, want, timeout) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    const all = [...vm.serial().matchAll(/WINHOLD CONFIGURE x=(\d+) y=(\d+) w=(\d+) h=(\d+)/g)];
    if (all.length) {
      const last = all[all.length - 1];
      const got = { x: +last[1], y: +last[2], w: +last[3], h: +last[4] };
      if (Object.keys(want).every(k => got[k] >= want[k][0] && got[k] <= want[k][1])) return got;
    }
    await sleep(150);
  }
  return null;
}

// 截图轮询：合成器上屏是异步的（TCG 下软件 Vulkan 一帧要几十毫秒到上百毫秒），
// 固定 sleep 会随机假失败。抓屏 → 断言 → 不过就重抓，直到超时。
async function until(vm, name, fn, timeout = 12000) {
  const end = Date.now() + timeout;
  let lastErr = null;
  while (Date.now() < end) {
    const f = await grab(vm, name);
    try {
      return await fn(f);
    } catch (e) {
      lastErr = e;
    }
    await sleep(500);
  }
  throw lastErr || new Error('timeout: ' + name);
}

// 起第 nth 个被测程序：runInDesktop 内部已会重试，这里再确认一次"确实起上"。
async function launch(vm, name, nth) {
  const cnt = () => vm.serial().split(`[run] ${name} ->`).length - 1;
  await vm.runInDesktop(`run ${name}`);
  const end = Date.now() + 15000;
  while (Date.now() < end && cnt() < nth) await sleep(300);
  if (cnt() < nth) throw new Error(`run ${name} 第 ${nth} 次没被执行（键入丢失）`);
}

module.exports = {
  name: 'winshell',
  desc: 'W-a/W-b/W-c：拖动/缩放/关闭命中 + dock/ACTIVATE/Alt-Tab + 会话锁',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await waitSerial(vm, 'WORKBENCH READY', 150000);
    console.log('[winshell] Workbench 就绪');

    // ---- 1. 起一个常驻 SSD 窗口 ----
    await launch(vm, 'winhold', 1);
    if (!(await waitSerial(vm, 'WINHOLD READY', 60000))) {
      console.log('[winshell] 串口尾部:\n' + vm.serial().split('\n').slice(-14).join('\n'));
      throw new Error('winhold 没有 READY');
    }
    console.log('[winshell] winhold 窗口已上屏 (200,200,400,300)');

    // ---- 1b. 键盘 autorepeat：按住 'a' 1.2s，应收到多条字节 ----
    // 内核 kbdout 在 500ms 后每 30ms 重放一次；判据是 winhold 串口
    // 里累计的 'a' 字节数 ≥ 3（一次真实按下 + 至少两次重复）。
    await vm.keyHold('a', 1200);
    await sleep(400);
    let aCount = 0;
    for (const m of vm.serial().matchAll(/WINHOLD KEY n=\d+ text=([^\n]*)/g)) {
      aCount += (m[1].match(/a/g) || []).length;
    }
    if (aCount < 3) {
      console.log('[winshell] KEY 事件累计:\n' + vm.serial().split('\n').filter(l => l.includes('WINHOLD KEY')).join('\n'));
      throw new Error(`autorepeat 不足：按住 1.2s 只收到 ${aCount} 个 'a'（期望 ≥3）`);
    }
    console.log(`[winshell] 键盘 autorepeat 通过（'a' × ${aCount}）`);

    // dock 已列出它：等外壳收到列表并重绘完（push 是异步的），再抓屏。
    if (!(await waitSerial(vm, '[dock] list n=1', 30000))) {
      console.log('[winshell] 等 dock 列表超时');
    }
    await sleep(600);
    let shot = await until(vm, '_winshell_dock1.ppm', (f) => {
      need('dock 底色(1900,1050)', ppmPixel(f, 1900, 1050), C_DOCK);
      needSlot('dock 槽位(150,1055)', ppmPixel(f, 150, 1055));
      return f;
    });
    console.log('[winshell] dock 已列出窗口');

    // ---- 2. W-a：标题栏拖动（200,214 → 500,414，右下 +200,+200）----
    await drag(vm, [300, 214], [500, 414]);
    if (!(await waitSerial(vm, '[compd] drag kind=Move', 30000))) {
      dump(vm);
      throw new Error('拖动没有触发 [compd] drag kind=Move');
    }
    if (!(await waitSerial(vm, 'WINHOLD CONFIGURE', 30000))) {
      dump(vm);
      throw new Error('拖动后客户端没有收到 CONFIGURE');
    }
    const moved = await waitConf(vm, { x: [396, 404], y: [396, 404], w: [398, 402], h: [298, 302] }, 30000);
    if (!moved) {
      dump(vm);
      throw new Error('拖动后几何不在 (400±4,400±4)');
    }
    console.log(`[winshell] 拖动：几何 (200,200) → (${moved.x},${moved.y}) 已投给客户端`);

    // ---- 3. W-a：右边框缩放（宽 400 → 460）----
    await drag(vm, [798, 500], [858, 500]);
    if (!(await waitSerial(vm, '[compd] drag kind=Resize', 30000))) {
      throw new Error('边框缩放没有触发 [compd] drag kind=Resize');
    }
    const resized = await waitConf(vm, { x: [396, 404], y: [396, 404], w: [455, 465], h: [298, 302] }, 30000);
    if (!resized) {
      dump(vm);
      throw new Error('缩放后宽度不在 460±5');
    }
    console.log(`[winshell] 缩放：宽 400 → ${resized.w} 已投给客户端`);

    // ---- 4. 再起一个窗口（同位置更高 z），dock 出现两个槽 ----
    // 先把焦点还给 Workbench：必须点在外壳根窗口里（根窗口 x=448..1472），
    // 之前点 (1490,230) 已经落在根窗口外，等于空点，键盘焦点仍在 winhold。
    await click(vm, [1000, 300]);
    await launch(vm, 'winhold', 2);    if (!(await waitCount(vm, 'WINHOLD READY', 2, 60000))) {
      throw new Error('第二个 winhold 没有 READY');
    }
    await sleep(600);
    if (!(await waitSerial(vm, '[dock] list n=2', 30000))) {
      dump(vm);
    }
    shot = await until(vm, '_winshell_dock2.ppm', (f) => {
      needSlot('dock 第二槽(318,1055)', ppmPixel(f, 318, 1055));
      return f;
    });
    console.log('[winshell] dock 已列出两个窗口');

    // ---- 5. W-b：点 dock 第一槽 → ACTIVATE 抬到最上层 ----
    const before = vm.serial().split('[dock] activate').length - 1;
    await click(vm, [20, 1055]);
    if (!(await waitCount(vm, '[dock] activate', before + 1, 30000))) {
      throw new Error('点击 dock 槽位没有发 ACTIVATE');
    }
    if (!(await waitSerial(vm, '[compd] activate owner=', 30000))) {
      throw new Error('compd 没有处理 ACTIVATE');
    }
    console.log('[winshell] dock → ACTIVATE → compd 已抬升目标窗口');

    shot = await until(vm, '_winshell_dock3.ppm', (f) => {
      need('被激活窗口标题栏(450,414)', ppmPixel(f, 450, 414), BAR_FOCUS);
      need('被激活槽位(150,1055)', ppmPixel(f, 150, 1055), C_SLOT_FOCUS);
      need('被激活窗口内容区(500,500)', ppmPixel(f, 500, 500), CONTENT);
      return f;
    });
    console.log('[winshell] ACTIVATE 后标题栏/槽位/内容像素正确');

    // ---- 6. W-a：关闭按钮 (x+w-16, y+9, 10,10) → 400+460-16=844 ----
    await click(vm, [849, 414]);
    if (!(await waitSerial(vm, '[compd] close-request owner=', 30000))) {
      throw new Error('关闭按钮没有触发 EV_CLOSE_REQUEST');
    }
    if (!(await waitSerial(vm, 'WINHOLD CLOSE', 30000))) {
      throw new Error('客户端没有收到 EV_CLOSE_REQUEST');
    }
    console.log('[winshell] 关闭按钮 → EV_CLOSE_REQUEST → 客户端退出');

    // ---- 7. W-b：Alt-Tab 切焦点（另一个 winhold 与 Workbench 之间）----
    const at0 = vm.serial().split('[compd] alttab').length - 1;
    vm.inputMode = 'hid';
    await vm.key('alt+tab');
    vm.inputMode = 'serial';
    if (!(await waitCount(vm, '[compd] alttab', at0 + 1, 30000))) {
      throw new Error('Alt-Tab 没有触发 [compd] alttab');
    }
    console.log('[winshell] Alt-Tab 已切焦点');

    // ---- 8. W-c：会话锁 ----
    // Alt-Tab 之后回到串口输入：HID send-key 在 alt+tab 之后有已知丢键
    // （同 §12.30 的枚举抖动），桌面收不到后续字符，会让这一步假失败。
    vm.inputMode = 'serial';
    await vm.runInDesktop('run sessiond');
    if (!(await waitSerial(vm, '[sessiond] locked', 120000))) {
      dump(vm);
      throw new Error('sessiond 没有锁定');
    }
    console.log('[winshell] sessiond 已置锁');
    shot = await until(vm, '_winshell_lock.ppm', (f) => {
      // (960,540) 正好压在"按 Enter 解锁"的字上（实测取到 C_DIM 字形），
      // 取左上空白区验底色，dock 区验"盖住"。
      need('锁屏底色(100,100)', ppmPixel(f, 100, 100), C_LOCK);
      need('锁屏盖住 dock(1900,1050)', ppmPixel(f, 1900, 1050), C_LOCK);
      return f;
    }, 20000);
    console.log('[winshell] 锁屏已全屏独占（dock 被盖）');

    vm.inputMode = 'hid';
    // 认证 fail-closed：空口令按 Enter **不能**解锁（旧行为是"Enter 即开锁"）。
    await vm.key('ret');
    await new Promise((r) => setTimeout(r, 600));
    if ((vm.serial() || '').includes('[sessiond] unlocked')) {
      throw new Error('空口令就解锁了（认证没生效）');
    }
    console.log('[winshell] 空口令被拒');
    // 正确口令（镜像里 root 的默认口令是 root）。
    await vm.type('root');
    await vm.key('ret');
    vm.inputMode = 'serial';
    if (!(await waitSerial(vm, '[sessiond] unlocked', 60000))) {
      dump(vm);
      throw new Error('口令正确却没有解锁');
    }
    console.log('[winshell] 口令认证解锁');

    noCrash(vm);
    await vm.stop().catch(() => {});
    console.log('[winshell] PASS');
  },
};
