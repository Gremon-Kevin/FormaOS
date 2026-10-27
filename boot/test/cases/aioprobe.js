// boot/test/cases/aioprobe.js — POSIX AIO 验收（WP7）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'aioprobe',
  desc: 'POSIX aio: 异步读写、aio_suspend 超时、sigevent 完成投递',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('aioprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('aioprobe: ALL GREEN') || s.includes('aioprobe: FAIL')) done = true;
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_aioprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('aioprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('aioprobe: ALL GREEN')) {
        throw new Error('aioprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('aioprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
