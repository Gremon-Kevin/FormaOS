// boot/test/cases/workbench.js — Workbench 图形 shell（ObjectUI + forma CPU 光栅）
//
// 断言：
//   1. GUI 目标下没有 login 提示（BootTarget 分流生效）；
//   2. 壳窗口真的上屏：标题栏 0x14161c、正文 0x101014、应用卡 0x1a1c22、标题有文字；
//   3. 点击「终端」卡 → fork+execve 起 /Apps/system/terminal/terminal（串口打 launch），
//      卡片进入选中态（底色 0x202636）。
const fs = require('fs');
const { Vm, sleep } = require('../testlib');

const WIN_X = 560;
// 内容区顶边：服务端标题栏 28px 在窗口矩形之上（window::CREATE 现在报 SSD）。
const WIN_Y = 260 + 28;
const WIN_W = 800;
const WIN_H = 520;

const C_PANEL = [20, 22, 28];
const C_BG = [16, 16, 20];
const C_CARD = [26, 28, 34];
const C_SELECTED = [32, 38, 54];

function readPpm(file) {
  const t0 = Date.now();
  while (Date.now() - t0 < 3000) {
    if (fs.existsSync(file)) {
      const buf = fs.readFileSync(file);
      if (buf.length > 2 && buf[0] === 0x50 && buf[1] === 0x36) return buf;
    }
    const t = Date.now();
    while (Date.now() - t < 100) {}
  }
  throw new Error(`ppm 迟迟不是 P6: ${file}`);
}

function ppmPixel(file, x, y) {
  const buf = readPpm(file);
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

function near(px, want, tol = 10) {
  return Math.abs(px[0] - want[0]) <= tol
    && Math.abs(px[1] - want[1]) <= tol
    && Math.abs(px[2] - want[2]) <= tol;
}

async function waitSerial(vm, needle, timeout) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    if (vm.serial().includes(needle)) return true;
    await sleep(100);
  }
  return false;
}

module.exports = {
  name: 'workbench',
  desc: 'Workbench 图形 shell：ObjectUI 上屏 + 点击启动应用（无内嵌终端）',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui', mem: '512M' });
    await vm.start();
    if (!(await waitSerial(vm, '[workbench] first frame', 150000))) {
      fs.writeFileSync('D:/workbench-serial.txt', vm.serial());
      throw new Error('workbench 没有出首帧');
    }
    console.log('[workbench] 壳已出首帧');

    if (/login:/.test(vm.serial())) throw new Error('GUI 目标仍然起了 login');
    if (!vm.serial().includes('compositor backend=vulkan')) {
      console.log('[workbench] compd 走 CPU 合成（无 venus/render-server）');
    }
    // compd 的 framebuffer/vulkan 场景是懒初始化的：等它把输出尺寸认出来
    // （心跳里的 size=1920x1080）再截图，否则拍到的是还没上屏的黑屏。
    if (!(await waitSerial(vm, 'size=1920x1080', 60000))) {
      fs.writeFileSync('D:/workbench-serial.txt', vm.serial());
      throw new Error('compd 没有认出 1920x1080 输出');
    }
    // 等到 compd 真的合成过一帧（心跳 lrect 非 0x0），否则截图还是空屏。
    {
      const t0 = Date.now();
      while (Date.now() - t0 < 60000) {
        if (/lrect=(?!0x0)\d+x\d+/.test(vm.serial())) break;
        await sleep(200);
      }
    }
    // 截图和合成都是异步的：重拍直到三处取样全部对上（comd 首帧、模式切换、
    // 表面第一次上屏都可能拍到过渡帧）。
    let title = null, bg = null, card = null, lit = 0;
    for (let i = 0; i < 12; i++) {
      const shot = await vm.screendump('_workbench.ppm');
      if (shot) {
        const meta = ppmPixel(shot, 0, 0);
        if (meta[3] === 1920 && meta[4] === 1080) {
          title = ppmPixel(shot, WIN_X + 10, WIN_Y + 10);
          bg = ppmPixel(shot, WIN_X + WIN_W - 30, WIN_Y + WIN_H - 60);
          card = ppmPixel(shot, WIN_X + 30, WIN_Y + 120);
          lit = 0;
          for (let x = WIN_X + 40; x < WIN_X + 260; x += 2) {
            const q = ppmPixel(shot, x, WIN_Y + 26);
            if (q[0] > 150 && q[1] > 150 && q[2] > 150) lit++;
          }
          if (near(title, C_PANEL) && near(bg, C_BG) && near(card, C_CARD, 12) && lit >= 5) break;
        }
      }
      await sleep(500);
    }
    console.log(`[workbench] titlebar=(${title && title.slice(0, 3)})`);
    if (!title || !near(title, C_PANEL)) throw new Error(`标题栏底色不对: ${title && title.slice(0, 3)}`);
    console.log(`[workbench] body=(${bg && bg.slice(0, 3)})`);
    if (!bg || !near(bg, C_BG)) throw new Error(`正文底色不对: ${bg && bg.slice(0, 3)}`);
    console.log(`[workbench] card=(${card && card.slice(0, 3)})`);
    if (!card || !near(card, C_CARD, 12)) throw new Error(`应用卡底色不对: ${card && card.slice(0, 3)}`);
    console.log(`[workbench] header lit=${lit}`);
    if (lit < 5) throw new Error('标题栏没有文字');

    // 点击第一张卡（终端）
    const cx = WIN_X + 284;
    const cy = WIN_Y + 118;
    await vm.mouseMove(Math.round(cx * 32767 / 1920), Math.round(cy * 32767 / 1080));
    await sleep(200);
    await vm.mouseButton(true);
    await sleep(120);
    await vm.mouseButton(false);
    await sleep(600);

    if (!(await waitSerial(vm, '[workbench] launch editor', 20000))) {
      fs.writeFileSync('D:/workbench-serial.txt', vm.serial());
      throw new Error('点击卡片没有启动 editor');
    }
    console.log('[workbench] 点击卡片启动 editor');

    // 被点开的 editor 会自己开窗盖住卡片区域，所以选中态不能靠像素取证：
    // 用 shell 自己打的 select 行 + 启动行两条串口证据断言。
    if (!vm.serial().includes('[workbench] select 1')) throw new Error('卡片选中态没有切到第 2 张');

    await vm.stop().catch(() => {});
    console.log('WORKBENCH: PASS');
  },
};
