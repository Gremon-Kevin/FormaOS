// boot/test/cases/mathtest.js — C 运行时 P4：libm（msun double/float + fenv 舍入模式）。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'mathtest',
  desc: 'exec mathtest：三角函数/指数/erf/gamma/取整/nextafter/fenv 舍入模式',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('mathtest');
    await waitScreenOrSerial(vm, 'mathtest: all ok', 30000);
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'mathtest: all ok');
    const failed = s.split('\n').filter(line => line.includes('FAIL ')).slice(0, 12);
    if (failed.length) throw new Error(`mathtest reported failures:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
