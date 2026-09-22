// boot/tests/symtest.js - symlink/link/readlink syscall regression
// Exercises kernel syscalls 304 (symlinkat), 305 (linkat), 306 (readlinkat).
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'symtest',
  desc: 'symlink/hard_link/readlink kernel syscall regression',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('symtest');
    const g = await waitScreen(vm, '[symtest] done', 20000);
    noCrash(vm);
    vgaHas(g, '[symtest] seed file: PASS');
    vgaHas(g, '[symtest] symlink(): PASS');
    vgaHas(g, '[symtest] readlink(): PASS');
    vgaHas(g, '[symtest] hard_link(): PASS');
    vgaHas(g, '[symtest] hardlink readback: PASS');
    vgaHas(g, '[symtest] done');
    vgaHas(g, '$');
    await vm.stop();
  },
};
