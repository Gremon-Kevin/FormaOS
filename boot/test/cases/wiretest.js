// boot/test/cases/wiretest.js — Wire A0：port 建连 + 双向消息（原生路径，零 fd）
const { Vm, vgaHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'wiretest',
  desc: 'Wire A0: PORT_CREATE → NS_LOOKUP → HELLO/WELCOME → SYNC 往返 → GOODBYE',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('wiretest');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE A0: PASS');
    await vm.stop();
  },
};
