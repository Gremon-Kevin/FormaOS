// boot/test/cases/fdraceprobe.js — 同一 fd 并发写的文件位置语义
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'fdraceprobe',
  desc: '同一 fd 上两个线程各写 1 MiB：文件 2 MiB 且无重叠',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('fdraceprobe');
      let done = false;
      for (let i = 0; i < 120 && !done; i++) {
        const s = vm.serial();
        if (s.includes('fdraceprobe: ALL GREEN') || s.includes('fdraceprobe: FAIL')) {
          done = true;
        }
        await sleep(500);
      }
      const s = vm.serial();
      noCrash(vm);
      if (!done) throw new Error('fdraceprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('fdraceprobe: ALL GREEN')) {
        throw new Error(
          'fdraceprobe FAIL\n' +
            s.split('\n').filter(l => l.includes('FAIL') || l.includes('fdraceprobe:')).join('\n'),
        );
      }
    } finally {
      await vm.stop();
    }
  },
};
