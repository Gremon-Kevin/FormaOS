// boot/test/cases/editor.js — 编辑器写文件 + 持久化（回归 BUG: 保存后 ls 崩溃 / 不持久化）
// 同时守住 framebuffer 的像素通道顺序：状态行用真彩 48;2;32;40;64（深藏青），
// 屏幕像素必须是 rgb(32,40,64)。若 BGR/RGB 分支写反，会变成 rgb(64,40,32)（棕色）。
const fs = require('fs');
const path = require('path');
const { Vm, vgaHas, noCrash, waitVgaChange, waitScreenOrSerial, sleep } = require('../testlib');

const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / 1920)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / 1080)));

/// 抓一张 PPM 截图（QEMU screendump；P6 原始 RGB）。
async function shot(vm, name) {
  const file = path.join(__dirname, '..', name);
  try { fs.unlinkSync(file); } catch {}
  const p = await vm.screendump(name);
  await sleep(300);
  if (!p) throw new Error('screendump 失败: ' + name);
  return p;
}

/// 统计 PPM 中恰好等于 (r,g,b) 的像素数。
function countColor(file, r, g, b) {
  const buf = fs.readFileSync(file);
  // P6 头：magic / width / height / maxval 四个 ASCII 字段，各以空白分隔。
  let i = 0;
  const tok = () => {
    while (i < buf.length && /\s/.test(String.fromCharCode(buf[i]))) i++;
    let s = '';
    while (i < buf.length && !/\s/.test(String.fromCharCode(buf[i]))) {
      s += String.fromCharCode(buf[i]);
      i++;
    }
    return s;
  };
  if (tok() !== 'P6') throw new Error('不是 P6 PPM: ' + file);
  tok(); tok(); tok();
  i++; // 头与像素之间的单个空白字节
  const px = buf.subarray(i);
  let n = 0;
  for (let k = 0; k + 2 < px.length; k += 3) {
    if (px[k] === r && px[k + 1] === g && px[k + 2] === b) n++;
  }
  return n;
}

module.exports = {
  name: 'editor',
  desc: 'editor 写 /t.txt → Ctrl-S 保存 → Ctrl-C 退出 → cat 读回，无崩溃；状态行真彩通道顺序正确',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('editor /t.txt', { wait: false });
    // 必须等编辑器真正接管终端再输入：sh 为子进程保留了 ICANON，编辑器
    // 启动前的按键会被行长规攒到回车，永远交不到 read_key()（现象：
    // 输入没反应、Ctrl-Q 退不出）。备用屏幕序列是"已接管"的可靠标志。
    await waitScreenOrSerial(vm, '\x1b[?1049h', 20000);
    await vm.type('hello world');
    // 等编辑器把整行渲染出来再保存：`type()` 只保证字节写进串口，tty→pty→
    // 编辑器这条链是异步的；立刻发 Ctrl-S 会把**还没到达的字符**存丢
    // （实测存成 "hllo"，`cat` 断言因此假失败）。
    try {
      await waitScreenOrSerial(vm, 'hello world', 10000);
    } catch (_) {
      // 超时就继续：保存断言会给出更具体的失败信息。
    }
    // 颜色取证：编辑器状态行 = 48;2;32;40;64。屏幕像素必须同序。
    const ppm = await shot(vm, '_dbg_editor_color.ppm');
    const navy = countColor(ppm, 32, 40, 64);
    const swapped = countColor(ppm, 64, 40, 32);
    if (swapped > navy) {
      throw new Error(
        'framebuffer 红蓝通道写反了：期望 rgb(32,40,64)（48;2;32;40;64），' +
        '实测 rgb(64,40,32) 像素 ' + swapped + ' > ' + navy +
        '（见 kernel vga.rs / libsystem fbconsole.rs 的 resolve_color）');
    }
    if (navy < 1000) {
      throw new Error('编辑器状态行未按 48;2;32;40;64 渲染（rgb(32,40,64) 像素仅 ' + navy + '）');
    }
    // 未保存退出必须弹确认：按 Ctrl-C 后 TUI 不应立刻退出；按 n 留在编辑器。
    const exitMark = vm.serial().length;
    await vm.key('ctrl+c');
    await sleep(1200);
    if (vm.serial().slice(exitMark).includes('\x1b[?1049l')) {
      throw new Error('编辑器未保存退出时未请求确认（直接退出）');
    }
    await vm.type('n');
    await sleep(400);

    // 鼠标点击底栏 [Ctrl-S 保存] 按钮（实际终端 31 行，0 基第 30 行；cell 18x34, margin 16）。
    let before = (await vm.vga()).text;
    await vm.mouseMove(absX(16 + 2 * 18 + 9), absY(16 + 30 * 34 + 17));
    await sleep(150);
    await vm.mouseButton(true);
    await sleep(100);
    await vm.mouseButton(false);
    await waitVgaChange(vm, before);
    before = (await vm.vga()).text;
    await vm.key('ctrl+c');
    await waitVgaChange(vm, before);
    // 保存退出后目录操作不应崩溃
    await vm.line('ls');
    await vm.line('cat /t.txt');
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'hello world');       // cat 读回了内容 → 持久化成功
    await vm.stop();
  },
};
