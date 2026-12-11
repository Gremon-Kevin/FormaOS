// boot/test/cases/zsh.js — 真实 C 程序 zsh（5.9.2）在 FormaOS 上的冒烟回归。
//
// 覆盖：动态链接（纯 C 程序）、argv/envp、内建/算术/循环/数组、外部命令
// 查找（PATH + execve）与管道。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'zsh',
  desc: 'exec /Apps/system/zsh/zsh：echo/算术/循环/外部命令/管道/数组',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line("zsh -c 'echo zsh-hello'");
    await waitScreenOrSerial(vm, 'zsh-hello', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    await vm.line("zsh -c 'x=41; echo $((x+1))'");
    await waitScreenOrSerial(vm, '42', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    await vm.line("zsh -c 'for i in a b c; do echo \"item:$i\"; done'");
    await waitScreenOrSerial(vm, 'item:c', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    // 外部命令（PATH 查找 + execve）：sort/head 来自 uutils coreutils。
    await vm.line("zsh -c 'whence -v sort'");
    await waitScreenOrSerial(vm, 'sort is /Apps/system/coreutils/sort', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    await vm.line("zsh -c 'sort < /Config/sudoers; echo SORT_RC=$?'");
    await waitScreenOrSerial(vm, 'SORT_RC=0', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    await vm.line("zsh -c 'sort < /Config/sudoers | head -20'");
    await waitScreenOrSerial(vm, 'sudoers', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    // 内置命令起头的管道 + SIGPIPE（head 提前退出，写端子 shell 收到 SIGPIPE）。
    await vm.line("zsh -c 'print ZZZ; for i in {1..5000}; do print $i; done | head -1'");
    await waitScreenOrSerial(vm, 'ZZZ', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    await vm.line("zsh -c 'a=(alpha beta gamma); print ${#a} ${a[2]}'");
    await waitScreenOrSerial(vm, '3 beta', 20000);
    await waitScreenOrSerial(vm, '@formaos', 20000);

    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'zsh-hello');
    serialHas(s, 'item:c');
    serialHas(s, 'sort is /Apps/system/coreutils/sort');
    serialHas(s, '3 beta');
    const failed = s.split('\n')
      .filter(line => /undefined symbol|zsh: no such|zsh: command not found|zsh: permission denied/.test(line))
      .slice(0, 12);
    if (failed.length) throw new Error(`zsh reported errors:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
