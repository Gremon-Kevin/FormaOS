// boot/test/cases/mlockprobe.js — POSIX 驻留保证验收（WP9）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'mlockprobe',
  desc: 'POSIX mlock/mlockall + RLIMIT_MEMLOCK 强制',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('mlockprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('mlockprobe: ALL GREEN') || s.includes('mlockprobe: FAIL')) {
          done = true;
        }
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_mlockprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('mlockprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('mlockprobe: ALL GREEN')) {
        throw new Error(
          'mlockprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('mlockprobe:')).join('\n'),
        );
      }
    } finally {
      await vm.stop();
    }
  },
};
