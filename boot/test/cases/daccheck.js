// boot/test/cases/daccheck.js — 临时回归:root 会话跑 dactest,验证 open/DAC 改写。
// 三盘启动下 QEMU 串口缓冲滞后明显,断言一律轮询(最长 120s)。
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'daccheck',
  desc: 'root 登录 + dactest 全量(验证 open 单次解析/DAC 复用改写)',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    // 命令注入走 `vm.line()`（默认串口）：HID send-key 有已知的丢键/停摆，
    // 曾让本用例在 10s 内就失败（命令没被执行 → 看不到 ALL GREEN）。
    await vm.line('dactest');
    // 轮询 ALL GREEN(串口缓冲分块刷出,单次抓屏会假阴性)
    let seen = false;
    let last = '';
    for (let i = 0; i < 240; i++) {
      const g = await vm.vga();
      last = g;
      if (g.text.includes('dactest: ALL GREEN')) { seen = true; break; }
      if (g.text.includes('dactest: FAIL')) break;
      await sleep(500);
    }
    const g = await vm.vga();
    console.log('--- VGA tail ---\n' + g.text.split('\n').filter(l => l.trim()).slice(-25).join('\n'));
    noCrash(vm);
    if (!seen) throw new Error('dactest: ALL GREEN not seen\n' + last.text.split('\n').filter(l => l.trim()).slice(-15).join('\n'));
    await vm.stop();
  },
};
