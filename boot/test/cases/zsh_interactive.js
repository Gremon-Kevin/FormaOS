// boot/test/cases/zsh_interactive.js — 交互式 zsh（ZLE + termcap + tty 作业控制）。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'zsh_interactive',
  desc: 'exec zsh（交互）：ZLE 行编辑、命令执行、内建 cd/pwd、exit',
  async run() {
    const vm = new Vm();
    await vm.start();
    // 启动交互式 zsh；vm.line 会等它自己的提示符。
    await vm.line('zsh');
    await waitScreenOrSerial(vm, 'zsh', 10000);
    await vm.line('echo interactive-ok');
    await waitScreenOrSerial(vm, 'interactive-ok', 20000);
    await vm.line('cd /Config/system');
    await vm.line('pwd');
    await waitScreenOrSerial(vm, '/Config/system', 20000);
    await vm.line('a=(one two); echo ${#a}:$a[1]');
    await waitScreenOrSerial(vm, '2:one', 20000);
    await vm.line('exit');
    await waitScreenOrSerial(vm, '@formaos', 20000);

    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'interactive-ok');
    serialHas(s, '2:one');
    const failed = s.split('\n')
      .filter(line => /undefined symbol|zsh: no such|zsh: command not found|zsh: permission denied/.test(line))
      .slice(0, 12);
    if (failed.length) throw new Error(`zsh interactive errors:\n  ${failed.join('\n  ')}`);
    await vm.stop();
  },
};
