// reboot 语义回归:shell `reboot` 必须触发真正的机器复位。
// QEMU 以 -no-reboot -no-shutdown 运行,复位后 VM 状态会离开 running,
// 因此用 query-status 判定(而不是等它重新启动)。
const { Vm, assert, sleep } = require('../testlib');

module.exports = {
  name: 'reboot',
  desc: 'shell reboot triggers a real machine reset (ACPI/PCI/8042 path)',
  async run() {
    const vm = new Vm();
    await vm.start();
    const mark = vm.serial().length;

    vm.serialSock.write('reboot\n');

    let saw = false;
    for (let i = 0; i < 120 && !saw; i++) {
      if (vm.serial().slice(mark).includes('System is rebooting')) saw = true;
      else await sleep(100);
    }
    assert(saw, '串口未出现 "System is rebooting"');

    let stopped = false;
    for (let i = 0; i < 120; i++) {
      const r = await vm.qmp('query-status');
      const st = r && r.return && r.return.status;
      if (st && st !== 'running') {
        stopped = true;
        break;
      }
      await sleep(100);
    }
    assert(stopped, '复位后 QEMU 仍处于 running(复位未生效)');

    await vm.stop();
  },
};
