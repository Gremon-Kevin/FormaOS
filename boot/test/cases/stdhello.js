// boot/test/cases/stdhello.js - minimal Rust std entry-point regression
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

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
    vgaHas(g, '#');
    await vm.stop();
  },
};
