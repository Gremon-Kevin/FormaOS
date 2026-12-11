// boot/test/cases/cstdiotest.js — C 运行时 stdio/stdlib 层（P1/P2）回归。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'cstdiotest',
  desc: 'exec cstdiotest：printf 家族、stdio 流（fopen/fread/fwrite/fseek）、qsort/strtol',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('cstdiotest');
    await waitScreenOrSerial(vm, 'cstdiotest: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'cstdiotest: all ok');
    // 有失败时程序会打印 FAIL 行；把它们带进错误信息，避免只看到
    // "reported failures" 还要去翻整份串口。
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`cstdiotest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
