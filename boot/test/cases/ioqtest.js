// boot/test/cases/ioqtest.js — IOQ v2 统一提交原语验收(cookie/CQE/门铃/RECV/失败掩码)
const { Vm, vgaHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'ioqtest',
  desc: 'IOQ v2: 批量提交 + cookie 对账 + CQE 完成端口 + 失败掩码',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('ioqtest');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'ioqtest: PASS');
    await vm.stop();
  },
};
