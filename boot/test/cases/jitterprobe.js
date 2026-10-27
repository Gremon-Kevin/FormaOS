// boot/test/cases/jitterprobe.js — 唤醒延迟基线（WP0）+ SCHED_SPORADIC。
// 用标准 vm.line 等待提示符（自定义 wait:false 在部分镜像上会让登录序列卡住）；
// 轮询期间持续落盘串口，挂起时也能看到最后一行。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'jitterprobe',
  desc: '唤醒延迟基线：clock_nanosleep / nanosleep + SCHED_SPORADIC',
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
      await vm.line('jitterprobe');
      let done = false;
      for (let i = 0; i < 90 && !done; i++) {
        await sleep(500);
        dump();
        const s = vm.serial();
        if (s.includes('jitterprobe: ALL GREEN') || s.includes('jitterprobe: FAIL')) done = true;
      }
      dump();
      const s = vm.serial();
      if (!done) {
        const tail = s.split('\n').filter((l) => l.includes('jitterprobe')).slice(-12).join('\n');
        throw new Error('jitterprobe 未达终态\n' + tail);
      }
      noCrash(vm);
      if (!s.includes('jitterprobe: ALL GREEN')) {
        throw new Error('jitterprobe FAIL\n' + s.split('\n').filter((l) => l.includes('jitterprobe')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
