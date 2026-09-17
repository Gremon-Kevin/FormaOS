// Shell command completion must enumerate the first executable directory in PATH.
const { Vm, vgaHas, noCrash, waitVgaChange } = require('../testlib');

module.exports = {
  name: 'tools_completion',
  desc: 'Tab completion lists commands from the configured PATH',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.type('st');
    const before = (await vm.vga()).text;
    await vm.key('tab');
    await waitVgaChange(vm, before);
    const afterFirstTab = (await vm.vga()).text;
    await vm.key('tab');
    await waitVgaChange(vm, afterFirstTab);
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'stdhello');
    vgaHas(g, 'stdtest');
    vgaHas(g, 'stdthread');
    await vm.stop();
  },
};
