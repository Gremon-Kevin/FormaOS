// boot/test/cases/wirecompd.js — compd 由 sysmgr 在 boot 时拉起（service.conf），
// 客户端走 libwire::Channel 连 svc:ui：GET_VERSION + SYNC 往返 + GOODBYE。
const { Vm, vgaHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'wirecompd',
  desc: 'compd (svc:ui) 由 sysmgr 启动；客户端连上并完成 GET_VERSION / SYNC',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('wiretest svc');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE SVC: PASS');
    await vm.stop();
  },
};
