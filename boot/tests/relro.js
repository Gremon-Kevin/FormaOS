const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'relro',
  desc: 'dynlinker: PT_GNU_RELRO is enforced with executable permissions preserved',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('dynprog');
    const screen = await waitScreen(vm, '[dynprobe] fini: PASS', 20000);
    noCrash(vm);
    vgaHas(screen, '[dynlinker] RELRO: PASS');
    vgaHas(screen, '[dynprog] system + reloc + tls + thread: PASS');
    await vm.stop();
  },
};
