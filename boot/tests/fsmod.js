// boot/tests/fsmod.js — 块层现代化验收:写回缓存 + fsync + 块级快照恢复
const { Vm, vgaHas, noCrash, waitPrompt, sleep } = require('../testlib');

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
    const g = await vm.vga();
    noCrash(vm);
    // 冻结时抓飞行记录器(零扰动)
    try { fs.unlinkSync('D:/formasrc/boot/flight_fsmod.bin'); } catch {}
    vm.sock.write(JSON.stringify({
      execute: 'pmemsave',
      arguments: { val: 0xce91000, size: 0x580000, filename: 'D:/formasrc/boot/flight_fsmod.bin' },
    }) + '\n');
    await sleep(2000);
    vgaHas(g, 'fsmod: snapshot');
    vgaHas(g, 'fsmod: PASS');
    vgaHas(g, 'fsmod done');
    await vm.stop();
  },
};
