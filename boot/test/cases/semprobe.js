// boot/test/cases/semprobe.js — POSIX 信号量验收（WP4）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'semprobe',
  desc: 'POSIX sem: 计数、sem_timedwait、命名信号量',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('semprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('semprobe: ALL GREEN') || s.includes('semprobe: FAIL')) done = true;
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_semprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('semprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('semprobe: ALL GREEN')) {
        throw new Error('semprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('semprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
