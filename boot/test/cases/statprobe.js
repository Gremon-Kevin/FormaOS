// statprobe — V2 文件身份/类型/flags 回归。
const { Vm, waitScreenOrSerial, noCrash } = require('../testlib');

module.exports = {
  name: 'statprobe',
  desc: 'stat/fstat/lstat、nlink、O_DIRECTORY/O_NOFOLLOW、getdents d_type、unlink 后 fstat',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('statprobe');
    await waitScreenOrSerial(vm, 'statprobe: ALL GREEN', 30000);
    const s = vm.serial();
    noCrash(vm);
    if (!s.includes('statprobe: ALL GREEN')) {
      throw new Error('statprobe 未通过\n' + s.split('\n').slice(-40).join('\n'));
    }
    await vm.stop();
  },
};
