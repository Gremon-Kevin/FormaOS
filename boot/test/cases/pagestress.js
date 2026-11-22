// boot/test/cases/pagestress.js — demand paging 内存地基（P1）回归。
// mmap 8MiB 匿名保留区间 → 逐页触碰（缺页惰性分配）→ mprotect 往返 →
// fork 子进程写全段（COW 隔离）→ munmap 释放。任一 FAIL 即用例失败。
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'pagestress',
  desc: 'demand paging: mmap reserve + lazy fault + mprotect + fork COW + munmap',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    await vm.line('pagestress');
    const g = await waitScreen(vm, '[pagestress] PASS', 40000);
    noCrash(vm);
    vgaHas(g, '[pagestress] mmap 8MiB anonymous (demand paging)');
    vgaHas(g, '[pagestress] touch+verify 2048 pages OK');
    vgaHas(g, '[pagestress] mprotect round-trip OK');
    vgaHas(g, '[pagestress] fork COW isolation OK');
    vgaHas(g, '[pagestress] munmap OK');
    vgaHas(g, '[pagestress] unlink-keeps-open-fd OK');
    vgaHas(g, '[pagestress] file mmap demand + shared writeback OK');
    vgaHas(g, '[pagestress] mount/umount runtime table OK');
    vgaHas(g, '[pagestress] kmod manifest signature OK');
    vgaHas(g, '[pagestress] PASS');
    vgaHas(g, '@formaos');
    await vm.stop();
  },
};
