// boot/test/cases/jitterprobe.js — 唤醒延迟基线 + SCHED_SPORADIC（WP0/P4）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'jitterprobe',
  desc: '唤醒延迟基线（nanosleep/condvar）+ POSIX SCHED_SPORADIC',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('jitterprobe');
      let done = false;
      for (let i = 0; i < 90 && !done; i++) {
        const s = vm.serial();
        if (s.includes('jitterprobe: ALL GREEN') || s.includes('jitterprobe: FAIL')) done = true;
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_jitterprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('jitterprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('jitterprobe: ALL GREEN')) {
        throw new Error('jitterprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('jitterprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
