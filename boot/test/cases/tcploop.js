// boot/test/cases/tcploop.js — TCP loopback（netstack medium-ip 回环接口）。
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'tcploop',
  desc: 'TCP 127.0.0.1：listen/accept/connect/双向读写',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    await vm.line('tcploop', { wait: false });
    let done = false;
    for (let i = 0; i < 120 && !done; i++) {
      const s = vm.serial();
      if (s.includes('tcploop: all green') || s.includes('tcploop: FAIL')) done = true;
      await sleep(1000);
    }
    noCrash(vm);
    const s = vm.serial();
    require('fs').writeFileSync(__dirname + '/_dbg_tcploop.serial.log', s);
    if (!done) throw new Error('tcploop 终态未出现\n' + s.split('\n').slice(-40).join('\n'));
    if (!s.includes('tcploop: all green')) {
      throw new Error('tcploop 失败\n' + s.split('\n').filter(l => l.includes('tcploop')).join('\n'));
    }
    await vm.stop();
  },
};
