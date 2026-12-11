// boot/test/cases/cxxstltest.js — P5b：libc++ 容器/算法/字符串。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'cxxstltest',
  desc: 'exec cxxstltest：string/vector/map/set/unordered/optional/variant/algorithm/function/memory',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('cxxstltest');
    await waitScreenOrSerial(vm, 'cxxstl: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'cxxstl: all ok');
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`cxxstltest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
