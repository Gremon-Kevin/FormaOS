// boot/test/cases/formainfo.js — A0：`forma-info` 列出 svc:ui 的 globals
const { Vm, vgaHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'formainfo',
  desc: 'A0: forma-info GET_GLOBALS 快照（display/surface/window/buffer/seat）',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('forma-info');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'FORMA-INFO: PASS');
    vgaHas(g, 'forma_display');
    await vm.stop();
  },
};
