// rlimprobe — RLIMIT_DATA / STACK / CPU。
const { Vm, waitScreenOrSerial, noCrash } = require('../testlib');

module.exports = {
  name: 'rlimprobe',
  desc: 'RLIMIT_DATA 限额、RLIMIT_STACK 子进程 SIGSEGV、RLIMIT_CPU SIGXCPU',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('rlimprobe');
    await waitScreenOrSerial(vm, 'rlimprobe: ALL GREEN', 40000);
    const s = vm.serial();
    noCrash(vm);
    if (!s.includes('rlimprobe: ALL GREEN')) {
      throw new Error('rlimprobe 未通过\n' + s.split('\n').slice(-50).join('\n'));
    }
    await vm.stop();
  },
};
