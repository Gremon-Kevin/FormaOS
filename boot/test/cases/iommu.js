// boot/test/cases/iommu.js — VT-d 受限域自检（隔离 + fail-closed）
//
// 内核在启用 TE 后跑 `iommu::selftest()`：建一个受限域、映射一页、
// 验证邻页不可翻译、identity 域仍可用、释放后 context P=0。失败会 panic，
// 这条用例同时确认它确实跑过（而不是 IOMMU 没启用悄悄跳过）。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'iommu',
  desc: 'VT-d 受限域：隔离自检 + 释放 fail-closed',
  async run() {
    const vm = new Vm();
    await vm.start();
    // 等 shell 可用，确保开机日志已经全部进入串口缓冲。
    await waitScreenOrSerial(vm, 'FormaOS login:', 150000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, '[IOMMU] VT-d enabled');
    serialHas(s, '[IOMMU] domain selftest ok (isolation + unmap + 2m + fail-closed)');
    await vm.stop();
  },
};
