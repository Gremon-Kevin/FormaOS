const { Vm, assert, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'large_image',
  desc: 'dynlinker: loads and touches a PT_LOAD image beyond 256 MiB',
  async run() {
    const vm = new Vm({ mem: '512M' });
    await vm.start();
    // Loading and touching a >256 MiB image on TCG takes minutes, far beyond
    // the default command-completion wait; send without waiting and rely on
    // the PASS marker below.
    await vm.line('dynlargeimage', { wait: false });
    const screen = await waitScreen(vm, '[dynlargeimage] PASS', 30000);
    noCrash(vm);
    assert(screen.text.includes('[dynlargeimage] PASS'),
      `large image fixture did not load and execute\n--- VGA ---\n${screen.text}`);
    await vm.stop();
  },
};
