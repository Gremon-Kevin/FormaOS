// boot/test/cases/sigaltprobe.js — POSIX sigaltstack + SA_ONSTACK 验收。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'sigaltprobe',
  desc: 'POSIX sigaltstack: 安装/查询/SA_ONSTACK 生效/撤销',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await vm.line('sigaltprobe');
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        const s = vm.serial();
        if (s.includes('sigaltprobe: ALL GREEN') || s.includes('sigaltprobe: FAIL')) done = true;
        await sleep(500);
      }
      const s = vm.serial();
      fs.writeFileSync(__dirname + '/_dbg_sigaltprobe.serial.log', s);
      noCrash(vm);
      if (!done) throw new Error('sigaltprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
      if (!s.includes('sigaltprobe: ALL GREEN')) {
        throw new Error('sigaltprobe FAIL\n' + s.split('\n').filter(l => l.includes('FAIL') || l.includes('sigaltprobe:')).join('\n'));
      }
    } finally {
      await vm.stop();
    }
  },
};
