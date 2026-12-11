// boot/test/cases/winroles.js — B4 验收：window 角色 / 装饰归属 / 状态机 / 焦点
// + 会话列出可用程序 + SSD 标题栏由 compd 画（客户端只交内容区）。
const fs = require('fs');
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

const BAR_FOCUS = [56, 56, 66];
const CLOSE = [255, 95, 87];
const CONTENT = [32, 64, 128];

function need(label, got, want, tol = 10) {
  console.log(`[winroles] ${label} = (${got.slice(0, 3).join(',')}) 期望 (${want.join(',')})`);
  if (got.slice(0, 3).some((v, i) => Math.abs(v - want[i]) > tol)) {
    throw new Error(`${label} 期望 (${want.join(',')}) 实得 (${got.slice(0, 3).join(',')})`);
  }
}

module.exports = {
  name: 'winroles',
  desc: 'B4：role/装饰/状态/焦点 + 会话可用程序清单 + SSD 标题栏',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    // 会话开场必须写明可用程序（不是让用户猜）。
    await waitText(vm, 'session] programs=', { timeout: 120000 });
    const serialBoot = vm.serial();
    if (!/session\] programs=\d+:[^\n]*wirepaint/.test(serialBoot)) {
      throw new Error('会话没有列出可用程序（或清单里没有 wirepaint）');
    }
    console.log('[winroles] 会话可用程序清单已打印');

    await vm.runInDesktop('run winroles');
    await waitText(vm, 'WINROLES PASS', { timeout: 150000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WINROLES PASS');

    const s = vm.serial();
    const must = [
      /WINROLES CREATE x=100 y=100 w=360 h=228 state=0x[0-9a-f]+/,
      /WINROLES MAX x=0 y=0 w=1920 h=1080/,
      /WINROLES RESTORE x=100 y=100 w=360 h=228/,
      /WINROLES DECO req=csd granted=1/,
      /WINROLES DECO req=ssd granted=0/,
      /WINROLES FOCUS x=100 y=100 w=360 h=228 state=0x[0-9a-f]*1/,
      /WINROLES POPUP x=140 y=140 w=120 h=80/,
      /WINROLES POPUP DECO req=ssd granted=2/,
      /WINROLES MOVE x=60 y=850 w=360 h=228/,
    ];
    for (const re of must) {
      if (!re.test(s)) throw new Error(`串口缺少/不符: ${re}`);
    }
    console.log('[winroles] 协议面断言全部通过');

    const shot = await vm.screendump('_winroles.ppm');
    await vm.stop().catch(() => {});
    if (!shot) throw new Error('screendump failed');

    // 窗口已移到 (60,850)，尺寸 360x228，SSD 标题栏 28px，内容区在下面。
    need('SSD 标题栏(70,860)', ppmPixel(shot, 70, 860), BAR_FOCUS);
    need('关闭按钮(409,864)', ppmPixel(shot, 409, 864), CLOSE);
    need('内容区(120,920)', ppmPixel(shot, 120, 920), CONTENT);
    console.log('[winroles] SSD 标题栏、关闭按钮与内容区像素均正确（无双画）');
  },
};
