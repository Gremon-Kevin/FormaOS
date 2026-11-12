// boot/test/cases/stdtest.js - real Rust std regression
// Covers stdout, args/env, cwd, fs metadata, allocation, and time.
const { Vm, vgaHas, noCrash, waitScreen, promptOk } = require('../testlib');

module.exports = {
  name: 'stdtest',
  desc: 'Real Rust std: io/env/fs/time/allocation regression',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('stdtest');
    const g = await waitScreen(vm, '[stdtest] done', 20000);
    noCrash(vm);
    vgaHas(g, '[stdtest] starting');
    vgaHas(g, '[stdtest] args: PASS');
    vgaHas(g, '[stdtest] env: PASS');
    vgaHas(g, '[stdtest] cwd=');
    vgaHas(g, '[stdtest] fs: PASS');
    vgaHas(g, '[stdtest] stat: PASS');
    vgaHas(g, '[stdtest] alloc: PASS');
    vgaHas(g, '[stdtest] time: PASS');
    vgaHas(g, '[stdtest] mmap-alloc: PASS');
    vgaHas(g, '[stdtest] done');
    // 提示符认 Powerline（sh 默认，结尾没有 `#`），见 0005 §12.69。
    promptOk(g);
    await vm.stop();
  },
};
