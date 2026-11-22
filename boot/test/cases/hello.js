// boot/test/cases/hello.js — 运行 hello：验证 Rust std 运行时、分配器和无崩溃
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'hello',
  desc: 'exec hello：Rust std runtime / allocation / Vec，运行到 done 无复位',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('hello');
    // VGA 文本在 tty 接管后不再保证镜像内核控制台输出；串口是权威文本源。
    // 屏幕只用于尽早看到输出，断言一律查串口。
    for (const needle of ['real std runtime', 'heap allocation OK', 'done']) {
      await waitScreenOrSerial(vm, needle, 30000);
    }
    await waitScreenOrSerial(vm, '@formaos', 30000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'real std runtime');
    serialHas(s, 'heap allocation OK');
    serialHas(s, 'done');              // 程序跑完
    // 程序退出后应回到 shell 提示符(root 为 "#",非 root 为 "$")。
    serialHas(s, '@formaos');
    await vm.stop();
  },
};
