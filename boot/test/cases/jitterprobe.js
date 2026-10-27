// boot/test/cases/jitterprobe.js — 唤醒延迟基线（WP0）。
// 故意不走 waitPrompt：本探针在定位"卡在哪一段"，必须能在挂起时也把串口
// 抓下来（每 500ms 落盘一次），否则只能看到 "终态未出现"。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'jitterprobe',
  desc: '唤醒延迟基线：clock_nanosleep / nanosleep / cond_timedwait 分段测量',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    const dump = () => {
      try {
        fs.writeFileSync(__dirname + '/_dbg_jitterprobe.serial.log', vm.serial());
      } catch {}
    };
    await vm.start();
    try {
      await vm.line('jitterprobe', { wait: false });
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        await sleep(500);
        dump();
        const s = vm.serial();
        if (s.includes('jitterprobe: ALL GREEN') || s.includes('jitterprobe: FAIL')) done = true;
      }
      dump();
      const s = vm.serial();
      if (!done) {
        const tail = s.split('\n').filter((l) => l.includes('jitterprobe')).slice(-12).join('\n');
        throw new Error('jitterprobe 未达终态（可能挂在某一段）\n' + tail);
      }
      noCrash(vm);
      if (!s.includes('jitterprobe: ALL GREEN')) {
        throw new Error('jitterprobe FAIL\n' + s.split('\n').filter((l) => l.includes('FAIL') || l.includes('jitterprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
