// boot/tests/daccheck.js — 临时回归:root 会话跑 dactest,验证 open/DAC 改写。
const { Vm, vgaHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'daccheck',
  desc: 'root 登录 + dactest 全量(验证 open 单次解析/DAC 复用改写)',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('dactest');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    console.log('--- VGA tail ---\n' + g.text.split('\n').filter(l => l.trim()).slice(-25).join('\n'));
    noCrash(vm);
    vgaHas(g, 'dactest: ALL GREEN');
    await vm.stop();
  },
};
