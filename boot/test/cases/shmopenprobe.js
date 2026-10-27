// boot/test/cases/shmopenprobe.js — POSIX 命名内存对象验收（WP8）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'shmopenprobe',
  desc: 'POSIX shm_open/shm_unlink + mmap(MAP_SHARED) 跨进程共享',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('shmopenprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('shmopenprobe: ALL GREEN') || s.includes('shmopenprobe: FAIL')) {
          done = true;
        }
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_shmopenprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('shmopenprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('shmopenprobe: ALL GREEN')) {
        throw new Error(
          'shmopenprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('shmopenprobe:')).join('\n'),
        );
      }
    } finally {
      await vm.stop();
    }
  },
};
