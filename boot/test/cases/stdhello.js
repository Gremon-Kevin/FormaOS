// boot/test/cases/stdhello.js - minimal Rust std entry-point regression
const { Vm, vgaHas, noCrash, waitScreen, promptOk } = require('../testlib');

module.exports = {
  name: 'stdhello',
  desc: 'Rust runtime minimal stdout smoke test',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('stdhello');
    const g = await waitScreen(vm, 'Hello FormaOS');
    noCrash(vm);
    vgaHas(g, 'Hello FormaOS');
    // 提示符断言要认 Powerline（sh 默认，结尾无 `#`）——比较末行是否为提示符，
    // 不要断言字面量 `#`（0005 §12.69）。
    promptOk(g);
    await vm.stop();
  },
};
