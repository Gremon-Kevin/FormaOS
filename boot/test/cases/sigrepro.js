// boot/test/cases/sigrepro.js — SIGCHLD→SignalStream 最小复现(50 轮)
const { Vm, vgaHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'sigrepro',
  desc: 'SA_SIGINFO handler→socketpair 流 + fork/exit ×50',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('sigrepro');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'sigrepro: 50 rounds ok');
    vgaHas(g, 'sigrepro done');
    await vm.stop();
  },
};
