// 临时取证（用后删除）：isotest 触发 ring-3 #PF 后能否回到提示符。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');
const DIR = 'D:/formasrc/boot/test/cases/';
module.exports = {
  name: 'zz3probe',
  desc: 'scratch: isotest -> prompt probe',
  async run() {
    const vm = new Vm();
    let verdict = 'unknown';
    try {
      await vm.start();
    } catch (e) {
      try { fs.writeFileSync(DIR + '_zz3_serial.txt', vm.serial()); } catch {}
      try { await vm.stop(); } catch {}
      throw e;
    }
    try {
      const before = (vm.serial().match(/root@formaos/g) || []).length;
      const mark = vm.serial().length;
      await vm.line('isotest', { wait: false });
      for (let i = 0; i < 30; i++) {
        await sleep(500);
        const tail = vm.serial().slice(mark);
        if (/login exited|tty exited/.test(tail)) { verdict = 'died'; break; }
        if ((vm.serial().match(/root@formaos/g) || []).length > before) { verdict = 'prompt'; break; }
      }
      if (verdict === 'unknown') verdict = 'stall';
    } finally {
      fs.writeFileSync(DIR + '_zz3_serial.txt', vm.serial());
      fs.writeFileSync(DIR + '_zz3_verdict.txt', verdict + '\n');
      try { await vm.stop(); } catch {}
    }
  },
};
