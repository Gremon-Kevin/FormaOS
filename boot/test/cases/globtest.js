// boot/test/cases/globtest.js — C 运行时 P3：glob/fnmatch/basename/dirname + C locale 层。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'globtest',
  desc: 'exec globtest：glob/fnmatch/basename/dirname、wctype/mbrtowc/strcoll、reallocarray',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('globtest');
    await waitScreenOrSerial(vm, 'globtest: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'globtest: all ok');
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`globtest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
