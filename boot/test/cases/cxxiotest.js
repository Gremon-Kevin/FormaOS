// boot/test/cases/cxxiotest.js — P5c：iostream/sstream/fstream/filesystem/chrono/locale。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'cxxiotest',
  desc: 'exec cxxiotest：iostream、sstream、fstream、<filesystem>、<chrono>、classic locale',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('cxxiotest');
    await waitScreenOrSerial(vm, 'cxxio: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'cxxio: all ok');
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`cxxiotest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
