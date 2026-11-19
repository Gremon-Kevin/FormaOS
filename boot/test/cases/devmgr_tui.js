// devmgr_tui — 前台设备管理 TUI：表格渲染、q/Esc 不退出。
const { Vm, assert, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'devmgr_tui',
  desc: 'devmgr 全屏设备 TUI：设备表渲染，q/Esc 不退出',
  async run() {
    const vm = new Vm();
    await vm.start();
    try {
      let m = vm.serial().length;
      await vm.line('devmgr bind ahci');
      assert(vm.serial().slice(m).includes('bind ahci ok'), 'kmod bind(ahci) 失败');
      m = vm.serial().length;
      await vm.line('devmgr unbind ahci');
      assert(vm.serial().slice(m).includes('err=95'), 'boot-critical ahci 应拒绝 unbind');
      const mark = vm.serial().length;
      vm.serialSock.write('devmgr\n');
      let seen = false;
      for (let i = 0; i < 150 && !seen; i++) {
        seen = vm.serial().slice(mark).includes('\x1b[?1049h');
        if (!seen) await sleep(100);
      }
      assert(seen, 'devmgr 未进入前台 TUI');
      let rendered = false;
      let tail = '';
      for (let i = 0; i < 100 && !rendered; i++) {
        tail = vm.serial().slice(mark);
        rendered = tail.includes('Ctrl-C');
        if (!rendered) await sleep(100);
      }
      assert(rendered, 'devmgr TUI 缺少底栏:\n' + tail.slice(-1200));

      const qMark = vm.serial().length;
      vm.serialSock.write('q');
      await sleep(500);
      assert(!vm.serial().slice(qMark).includes('\x1b[?1049l'), 'q 不应退出 devmgr TUI');

      const escMark = vm.serial().length;
      vm.serialSock.write('\x1b');
      await sleep(500);
      assert(!vm.serial().slice(escMark).includes('\x1b[?1049l'), 'Esc 不应退出 devmgr TUI');

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
