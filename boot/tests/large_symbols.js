const { Vm, assert, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'large_symbols',
  desc: 'dynlinker: resolves symbol 69999 from a 70000-entry dynsym table',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('dynlargesymbols');
    const screen = await waitScreen(vm, '[dynlargesymbols] PASS', 30000);
    noCrash(vm);
    assert(screen.text.includes('[dynlargesymbols] PASS'),
      `70000-symbol fixture did not resolve its high-index symbol\n--- VGA ---\n${screen.text}`);
    await vm.stop();
  },
};
