const { Vm, assert, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'closure',
  desc: 'dynlinker: launch-closure success or explicit untrusted degradation',
  async run() {
    const vm = new Vm();
    await vm.start();
    // dynprog exercises dlopen + closure handling and can exceed the default
    // command-completion wait on TCG; send without waiting and rely on the
    // fini marker below.
    await vm.line('dynprog', { wait: false });
    const screen = await waitScreen(vm, '[dynprobe] fini: PASS', 20000);
    noCrash(vm);
    const closure = screen.text.includes('[dynlinker] launch closure: PASS');
    const fallback = screen.text.includes('[dynlinker] launch closure: unavailable')
      && screen.text.includes('[dynlinker] namespace: UNTRUSTED');
    assert(closure || fallback,
      `closure result was neither trusted nor explicit untrusted fallback\n--- VGA ---\n${screen.text}`);
    await vm.stop();
  },
};
