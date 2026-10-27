// boot/test/cases/timedwaitprobe.js — POSIX 定时等待验收（WP1）。
// 断言 pthread_cond_timedwait 的真实超时语义：默认时钟/单调钟/过期截止/
// 唤醒优先/broadcast/超时风暴/非法时钟。任何一项挂死或错答都算失败。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'timedwaitprobe',
  desc: 'POSIX timedwait: ETIMEDOUT 语义、时钟选择、唤醒竞争',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('timedwaitprobe');
      let done = false;
      for (let i = 0; i < 90 && !done; i++) {
        const s = vm.serial();
        if (s.includes('timedwaitprobe: ALL GREEN') || s.includes('timedwaitprobe: FAIL')) {
          done = true;
        }
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_timedwaitprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('timedwaitprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('timedwaitprobe: ALL GREEN')) {
        throw new Error(
          'timedwaitprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('timedwaitprobe:')).join('\n'),
        );
      }
    } finally {
      await vm.stop();
    }
  },
};
