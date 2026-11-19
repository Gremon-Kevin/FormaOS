// sysmgr_tui — 前台服务管理 TUI：全屏渲染、列对齐、q/Esc 不退出。
const { Vm, assert, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'sysmgr_tui',
  desc: 'sysmgr 全屏服务 TUI：列表/操作项渲染，q/Esc 不退出',
  async run() {
    const vm = new Vm();
    await vm.start();
    try {
      let m = vm.serial().length;
      await vm.line('LC_ALL=C sysmgr --help');
      const help = vm.serial().slice(m);
      assert(help.includes('System Manager'), 'LC_ALL=C sysmgr --help 未输出英文');
      m = vm.serial().length;
      await vm.line('LC_ALL=C devmgr --help');
      const devHelp = vm.serial().slice(m);
      assert(devHelp.includes('Devices Manager'), 'LC_ALL=C devmgr --help 未输出英文');
      m = vm.serial().length;
      await vm.line('service status console');
      const aliasOut = vm.serial().slice(m);
      assert(aliasOut.includes('state=running'), 'service 别名未指向 sysmgr 服务控制');
      const mark = vm.serial().length;
      vm.serialSock.write('sysmgr\n');
      let seen = false;
      for (let i = 0; i < 150 && !seen; i++) {
        const tail = vm.serial().slice(mark);
        seen = tail.includes('\x1b[?1049h');
        if (!seen) await sleep(100);
      }
      assert(seen, 'sysmgr 未进入前台 TUI');
      let rendered = false;
      let tail = '';
      for (let i = 0; i < 100 && !rendered; i++) {
        tail = vm.serial().slice(mark);
        rendered = tail.includes('Ctrl-C');
        if (!rendered) await sleep(100);
      }
      assert(rendered, 'TUI 缺少底栏:\n' + tail.slice(-1200));
      assert(tail.includes('系统管理器') || tail.includes('System Manager'), 'TUI 缺少标题');

      const qMark = vm.serial().length;
      vm.serialSock.write('q');
      await sleep(500);
      assert(!vm.serial().slice(qMark).includes('\x1b[?1049l'), 'q 不应退出 sysmgr TUI');

      const escMark = vm.serial().length;
      vm.serialSock.write('\x1b');
      await sleep(500);
      assert(!vm.serial().slice(escMark).includes('\x1b[?1049l'), 'Esc 不应退出 sysmgr TUI');

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
