// boot/tests/shell.js — shell 内建命令 ls / echo / ps
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'shell',
  desc: 'shell 内建：ls 列目录 / echo 回显 / ps 列进程',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('ls /System');
    await vm.line('echo hi_there');
    await vm.line('ps');
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'bin');              // ls 至少列出 /bin
    vgaHas(g, 'hi_there');        // echo 回显
    vgaHas(g, 'idle');            // ps 列出 idle(PID0)
    vgaHas(g, 'init');            // 和 init(PID1)
    await vm.stop();
  },
};
