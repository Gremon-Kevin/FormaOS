// boot/test/cases/platform.js - kernel/user platform contract regression
const { Vm, vgaHas, noCrash, waitPrompt, waitScreen } = require('../testlib');

module.exports = {
  name: 'platform',
  desc: 'syscall platform contract: fs/cwd/env/alloc/exec/wait',
  async run() {
    const vm = new Vm();
    await vm.start();
    await waitPrompt(vm);

    await vm.line('stdtest');
    let g = await waitScreen(vm, '[stdtest] done', 20000);
    noCrash(vm);
    vgaHas(g, '[stdtest] env: PASS');
    vgaHas(g, '[stdtest] fs: PASS');
    vgaHas(g, '[stdtest] mmap-alloc: PASS');
    vgaHas(g, '[stdtest] done');

    await vm.line('forktest');
    g = await waitScreen(vm, '== forktest done ==', 20000);
    noCrash(vm);
    vgaHas(g, 'A PASS');
    vgaHas(g, 'B PASS');
    vgaHas(g, 'C PASS');
    vgaHas(g, '== forktest done ==');
    await vm.stop();
  },
};
