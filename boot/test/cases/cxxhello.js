// boot/test/cases/cxxhello.js — C++ 运行时（libc++abi）最小回归。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'cxxhello',
  desc: 'exec cxxhello：new/delete、throw/catch、RTTI、虚函数（libc++.so）',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('cxxhello');
    await waitScreenOrSerial(vm, 'cxxabi: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'cxxabi: all ok');
    if (s.includes('FAIL ')) throw new Error('cxxhello reported failures');
    await vm.stop();
  },
};
