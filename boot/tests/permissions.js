// boot/tests/permissions.js - chmod and ls metadata regression
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'permissions',
  desc: 'POSIX mode metadata: chmod changes ls output',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('touch /tmp/permtest');
    await vm.line('chmod 600 /tmp/permtest');
    await vm.line('ls /tmp');
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, '-rw------- 0 0 0 permtest');
    await vm.stop();
  },
};
