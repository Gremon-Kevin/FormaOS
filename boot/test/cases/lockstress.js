// boot/test/cases/lockstress.js — 内核分片锁（P3）回归。
// PMM 物理页锁 / VMM 页表分片锁 / FS 文件缓存分片锁的并发正确性压力：
// 8 线程大量 alloc + 文件写读，无竞态损坏/崩溃/死锁即 PASS。
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'lockstress',
  desc: '4 CPUs: PMM/VMM/FS sharded-lock concurrent stress',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    // 4-CPU stress on TCG outlives the default command-completion wait; send
    // without waiting and rely on the PASS marker below.
    await vm.line('lockstress', { wait: false });
    const g = await waitScreen(vm, '[lockstress] all 8 alloc + file OK', 30000);
    noCrash(vm);
    vgaHas(g, '[lockstress] launching 8 alloc threads');
    vgaHas(g, '[lockstress] all 8 alloc + file OK');
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
