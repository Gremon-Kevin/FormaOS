// boot/test/cases/sigrepro.js — SIGCHLD→SignalStream 最小复现(50 轮)
// 同 stdtest：VGA 文本面偶发不镜像，串口才是权威文本源。
const { Vm, serialHas, noCrash, waitPrompt } = require('../testlib');

module.exports = {
  name: 'sigrepro',
  desc: 'SA_SIGINFO handler→socketpair 流 + fork/exit ×50',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('sigrepro');
    await vm.key('ret');
    await waitPrompt(vm, 120000, { text: before.text, serial: beforeSerial });
    noCrash(vm);
    const s = vm.serial().slice(beforeSerial.length);
    serialHas(s, 'sigrepro: 50 rounds ok');
    serialHas(s, 'sigrepro done');
    await vm.stop();
  },
};
