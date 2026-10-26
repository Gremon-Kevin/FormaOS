// boot/test/cases/signal.js — 运行 sigtest：验证 POSIX 信号（捕获+sigreturn / 阻塞掩码 / SIGKILL）
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'signal',
  desc: 'exec sigtest：自定义 handler 捕获+sigreturn / sigprocmask 阻塞 / SIGKILL 终止子进程',
  async run() {
    const vm = new Vm();
    try {
        await vm.start();
        await vm.line('sigtest');
    } catch (e) {
        try { require('fs').writeFileSync(__dirname + '/_signal_serial.txt', vm.serial().join(String.fromCharCode(10))); } catch (_) {}
        throw e;
    }
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'test1 catch: PASS');   // 自定义 handler 捕获并 sigreturn 后继续
    vgaHas(g, 'test2 mask: PASS');    // 阻塞时不投递，解除后投递
    vgaHas(g, 'test3 kill: PASS');    // SIGKILL 终止子进程，父 wait 回收
    vgaHas(g, 'sigtest: ALL PASS');
    // 程序退出后应回到 shell 提示符
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
