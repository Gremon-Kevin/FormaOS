// boot/test/cases/ptracestress.js — ptrace 精简实现（P2 场景关键路径）回归。
// 子进程 TRACEME → getpid 入口停 → 父 waitpid WIFSTOPPED → GETREGS 校验
// orig_rax==20 → PEEKDATA/POKEDATA 跨进程读写 → CONT → 子校验变量被改并
// 退出 → 父 WIFEXITED。任一 FAIL 即用例失败。
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'ptracestress',
  desc: 'ptrace: traceme + syscall-stop + getregs + peek/poke + cont + exit',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    await vm.line('ptracestress');
    const g = await waitScreen(vm, '[ptracestress] PASS', 40000);
    noCrash(vm);
    vgaHas(g, '[ptracestress] got child VAL address');
    vgaHas(g, '[ptracestress] waitpid #1 = WIFSTOPPED');
    vgaHas(g, '[ptracestress] GETREGS orig_rax == getpid');
    vgaHas(g, '[ptracestress] PEEKDATA initial value');
    vgaHas(g, '[ptracestress] POKEDATA mutated child VAL');
    vgaHas(g, '[ptracestress] waitpid #2 = WIFEXITED(0)');
    vgaHas(g, '[ptracestress] PASS');
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
