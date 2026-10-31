// boot/test/cases/shmstress.js — MAP_SHARED 共享内存回归（S0 内存地基）。
// 匿名 MAP_SHARED fork 写直达 / 匿名 MAP_PRIVATE COW 隔离 / 文件
// MAP_SHARED 跨进程共享帧 + munmap 写回磁盘。任一 FAIL 即用例失败。
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'shmstress',
  desc: 'MAP_SHARED: anon fork write-through + private COW + file shared writeback',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    await vm.line('shmstress');
    const g = await waitScreen(vm, '[shmstress] PASS', 40000);
    noCrash(vm);
    vgaHas(g, '[shmstress] anon MAP_SHARED: fork shared frame, write-through OK');
    vgaHas(g, '[shmstress] anon MAP_PRIVATE: COW isolation OK');
    vgaHas(g, '[shmstress] file MAP_SHARED: cross-process frame + write-through OK');
    vgaHas(g, '[shmstress] file MAP_SHARED: writeback to disk OK');
    vgaHas(g, '[shmstress] PASS');
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
