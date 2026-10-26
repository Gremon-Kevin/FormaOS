// boot/test/cases/hello.js — 运行 hello：验证 Rust std 运行时、分配器和无崩溃
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'hello',
  desc: 'exec hello：Rust std runtime / allocation / Vec，运行到 done 无复位',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('hello');
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'real std runtime');
    vgaHas(g, 'heap allocation OK');
    vgaHas(g, 'done');              // 程序跑完
    // 程序退出后应回到 shell 提示符(root 为 "#",非 root 为 "$")。
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
