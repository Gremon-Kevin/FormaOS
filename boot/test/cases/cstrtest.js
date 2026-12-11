// boot/test/cases/cstrtest.js — FreeBSD libc string/ctype 层（P0）回归。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'cstrtest',
  desc: 'exec cstrtest：strlen/str*/mem*/strlcpy/strverscmp/ctype 与 Rust 侧对照',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('cstrtest');
    await waitScreenOrSerial(vm, 'cstrtest: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'cstrtest: all ok');
    // 有失败时程序会打印 FAIL 行，串口里不应出现。
    if (s.includes('FAIL ')) throw new Error('cstrtest reported failures');
    await vm.stop();
  },
};
