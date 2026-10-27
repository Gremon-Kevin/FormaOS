// boot/test/cases/pselectprobe.js — POSIX pselect 验收（WP6）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'pselectprobe',
  desc: 'POSIX pselect: 超时、可读检测、原子 sigmask 与恢复',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('pselectprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('pselectprobe: ALL GREEN') || s.includes('pselectprobe: FAIL')) done = true;
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_pselectprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('pselectprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('pselectprobe: ALL GREEN')) {
        throw new Error('pselectprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('pselectprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
