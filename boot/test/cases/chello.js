// boot/test/cases/chello.js — 最小 C 程序启动链（libsystem _start / main / environ）
// 与 fork/wait/signal 语义（sigsuspend + SIGCHLD，zsh 作业等待依赖）。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'chello',
  desc: 'exec chello：C 入口、argv/environ、fork/wait3、SIGCHLD+sigsuspend',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('chello');
    await waitScreenOrSerial(vm, 'chello argc=1', 25000);
    await waitScreenOrSerial(vm, 'nullfd=', 20000);
    await waitScreenOrSerial(vm, 'wait r=', 20000);
    await waitScreenOrSerial(vm, 'wait3 direct r=', 20000);
    await waitScreenOrSerial(vm, 'usr1 got=', 20000);
    await waitScreenOrSerial(vm, 'sigchld got=', 20000);
    await waitScreenOrSerial(vm, 'sigchld3 got=', 20000);
    await waitScreenOrSerial(vm, 'execv wait r=', 20000);
    await waitScreenOrSerial(vm, 'execve wait r=', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'chello argc=1');
    const m = s.match(/chello argc=(\d+) argv0=(\S+) env=(\d+)/);
    if (!m) throw new Error('chello output missing');
    if (Number(m[3]) < 3) throw new Error(`environ too short: ${m[3]}`);
    const w = s.match(/wait r=(\d+) status=(\d+)/);
    if (!w) throw new Error('wait output missing');
    if (Number(w[2]) !== 7 * 256) throw new Error(`unexpected wait status: ${w[2]}`);
    const w3 = s.match(/wait3 direct r=(\d+) status=(\d+)/);
    if (!w3 || Number(w3[2]) !== 15 * 256) throw new Error('wait3 direct failed');
    const g = s.match(/sigchld got=(\d+) r=(\d+) status=(\d+)/);
    if (!g || Number(g[1]) !== 1) throw new Error('SIGCHLD/sigsuspend did not deliver');
    const g3 = s.match(/sigchld3 got=(\d+) reaped=(\d+)/);
    if (!g3 || Number(g3[1]) !== 1 || Number(g3[2]) < 1) {
      throw new Error('SIGCHLD handler wait3/sigsuspend failed');
    }
    await vm.stop();
  },
};
