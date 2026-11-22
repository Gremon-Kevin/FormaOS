// boot/test/cases/v10probe.js — V10 POSIX 上限回归（env 128K / 栈 8M / pthread 2M / 长路径）
const { Vm, serialHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'v10probe',
  desc: 'V10 上限：128K 环境 / 8M 主栈 / 2M pthread 栈 / 长路径',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('v10probe');
    for (let i = 0; i < 120 && !vm.serial().includes('v10probe: done'); i++) {
      if (vm.serial().includes('v10probe: FAIL')) break;
      await sleep(500);
    }
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'v10probe: ok   env 100000 setenv');
    serialHas(s, 'v10probe: ok   env 100000 roundtrip');
    serialHas(s, 'v10probe: ok   main stack 1.6MiB recursion');
    serialHas(s, 'v10probe: ok   pthread stack 1MiB recursion');
    serialHas(s, 'v10probe: ok   long path ENOENT');
    serialHas(s, 'v10probe: done');
    await vm.stop();
  },
};
