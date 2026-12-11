// boot/test/cases/regextest.js — C 运行时 P3：POSIX regex（regcomp/regexec/regerror）。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'regextest',
  desc: 'exec regextest：POSIX ERE/BRE、分组、字符类、REG_ICASE/NEWLINE/STARTEND、regerror',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('regextest');
    await waitScreenOrSerial(vm, 'regextest: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'regextest: all ok');
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`regextest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
