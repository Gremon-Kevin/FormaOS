// boot/test/cases/mqprobe.js — POSIX 消息队列验收（WP5）。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'mqprobe',
  desc: 'POSIX mq: 优先级、容量、超时、阻塞唤醒、mq_notify、unlink',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('mqprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('mqprobe: ALL GREEN') || s.includes('mqprobe: FAIL')) done = true;
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_mqprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('mqprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('mqprobe: ALL GREEN')) {
        throw new Error('mqprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('mqprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
