// boot/test/cases/asynctest.js — Tokio runtime/timer/sync/blocking/fs probe.
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'asynctest',
  desc: 'Tokio on FormaOS: current_thread + multi_thread + time + sync + spawn_blocking + fs',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('asynctest');
      let done = false;
      // Keep this short: a broken async runtime must fail fast, not hold CI.
      for (let i = 0; i < 40 && !done; i++) {
        const s = vm.serial();
        if (s.includes('asynctest: ALL GREEN') || s.includes('asynctest: FAIL')) done = true;
        await sleep(300);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_asynctest.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('asynctest 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('asynctest: ALL GREEN')) {
        throw new Error('asynctest FAIL\n' + s.split('\n').slice(-30).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
