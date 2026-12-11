// boot/test/cases/cxxtest.js — P5d：thread/mutex/atomic/condition_variable/future。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'cxxtest',
  desc: 'exec cxxtest：std::thread、atomic、mutex、condition_variable、promise/future、shared_mutex',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('cxxtest');
    await waitScreenOrSerial(vm, 'cxxthread: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'cxxthread: all ok');
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`cxxtest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
