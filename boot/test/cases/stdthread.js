const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'stdthread',
  desc: 'Rust std::thread spawn/join, TLS isolation, and slot reuse',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('stdthread');
    const g = await waitScreen(vm, 'thread result 84');
    noCrash(vm);
    vgaHas(g, 'thread result 84');
    vgaHas(g, '#');
    await vm.stop();
  },
};
