// boot/test/cases/fsmod.js — 块层现代化验收:写回缓存 + fsync + 块级快照恢复
// 三盘启动下 QEMU 串口缓冲滞后明显,断言一律轮询(最长 120s)。
const { Vm, noCrash, waitPrompt, sleep } = require('../testlib');
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '..', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');


module.exports = {
  name: 'fsmod',
  desc: '写回缓存 + fsync + 块级 CoW 快照(创建/修改/恢复)',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('fsmod');
    await vm.key('ret');
    await waitPrompt(vm, 90000, { text: before.text, serial: beforeSerial });
    noCrash(vm);
    // 轮询三连标记(串口缓冲分块刷出,单次抓屏会假阴性)
    const needles = ['fsmod: snapshot', 'fsmod: PASS', 'fsmod done'];
    for (const needle of needles) {
      let seen = false;
      for (let i = 0; i < 240; i++) {
        const g = await vm.vga();
        if (g.text.includes(needle)) { seen = true; break; }
        if (g.text.includes('fsmod: FAIL') || g.text.includes('panic')) break;
        await sleep(500);
      }
      if (!seen) {
        const g = await vm.vga();
        throw new Error(`"${needle}" not seen\n` + g.text.split('\n').filter(l => l.trim()).slice(-15).join('\n'));
      }
    }
    // 冻结时抓飞行记录器(零扰动)
    try { fs.unlinkSync(fixture('flight_fsmod.bin')); } catch {}
    vm.sock.write(JSON.stringify({
      execute: 'pmemsave',
      arguments: { val: 0xce91000, size: 0x580000, filename: fixture('flight_fsmod.bin') },
    }) + '\n');
    await sleep(2000);
    await vm.stop();
  },
};
