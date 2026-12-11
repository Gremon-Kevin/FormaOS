// boot/test/cases/localetest.js — POSIX locale 回归（分类 locale / 镜像数据 / 排序）。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'localetest',
  desc: 'exec localetest：setlocale 分类/环境解析、locale 数据、UCA 排序',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('localetest');
    await waitScreenOrSerial(vm, 'localetest: all ok', 40000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'localetest: all ok');
    const failed = s.split('\n')
      .filter(line => /^FAIL |localetest: FAILED/.test(line))
      .slice(0, 20);
    if (failed.length) throw new Error(`localetest failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
