// boot/test/cases/sigqueueprobe.js — POSIX sigqueue/siginfo 验收（WP2）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'sigqueueprobe',
  desc: 'POSIX sigqueue: si_value 传递、si_code、kill 不继承旧值',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('sigqueueprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('sigqueueprobe: ALL GREEN') || s.includes('sigqueueprobe: FAIL')) {
          done = true;
        }
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_sigqueueprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('sigqueueprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('sigqueueprobe: ALL GREEN')) {
        throw new Error(
          'sigqueueprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('sigqueueprobe:')).join('\n'),
        );
      }
    } finally {
      await vm.stop();
    }
  },
};
