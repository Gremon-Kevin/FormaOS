// sysfuzz — 随机参数系统调用健壮性探针。
const { Vm, waitScreenOrSerial, noCrash } = require('../testlib');

module.exports = {
  name: 'sysfuzz',
  desc: '随机 fd/路径/长度/空指针系统调用；子进程可被杀，内核必须存活',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('sysfuzz');
    await waitScreenOrSerial(vm, 'sysfuzz: ALL GREEN', 30000);
    const s = vm.serial();
    noCrash(vm);
    if (!s.includes('sysfuzz: ALL GREEN')) {
      throw new Error('sysfuzz 未通过\n' + s.split('\n').slice(-40).join('\n'));
    }
    await vm.stop();
  },
};
