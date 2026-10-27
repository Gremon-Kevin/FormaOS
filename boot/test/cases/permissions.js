// boot/test/cases/permissions.js - chmod and ls metadata regression
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'permissions',
  desc: 'POSIX mode metadata: chmod changes ls output',
  async run() {
    const vm = new Vm();
    await vm.start();
    const crashMark = vm.mark();
    await vm.line('touch /tmp/permtest');
    await vm.line('chmod 600 /tmp/permtest');
    await vm.line('ls -l /tmp');
    const g = await vm.vga();
    noCrash(vm, crashMark);
    // uutils ls -l 格式(链接数/属主名/日期列与旧内置 ls 不同),只
    // 严格匹配模式位与文件名。
    vgaHas(g, '-rw-------');
    vgaHas(g, 'permtest');
    await vm.stop();
  },
};
