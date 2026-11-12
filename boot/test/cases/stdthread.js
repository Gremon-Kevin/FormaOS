const { Vm, vgaHas, noCrash, waitScreen, promptOk } = require('../testlib');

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
    // 提示符认 Powerline（sh 默认，结尾没有 `#`），见 0005 §12.69。
    promptOk(g);
    await vm.stop();
  },
};
