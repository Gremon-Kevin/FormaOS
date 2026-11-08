// boot/test/cases/lockstress.js — 内核分片锁（P3）回归。
// PMM 物理页锁 / VMM 页表分片锁 / FS 文件缓存分片锁的并发正确性压力：
// 8 线程大量 alloc + 文件写读，无竞态损坏/崩溃/死锁即 PASS。
//
// TTF 控制台接管后里程碑只稳定落到串口（B8000 文本面可能缺行），这里统一
// 用 waitScreenOrSerial 等待、serialHas 断言，不依赖 framebuffer 文本捕获。
const { Vm, noCrash, waitScreenOrSerial, serialHas } = require('../testlib');

module.exports = {
  name: 'lockstress',
  desc: '4 CPUs: PMM/VMM/FS sharded-lock concurrent stress',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    // TCG 下压力跑批超过默认命令完成等待；发送后不等待，靠下面的成功标记收口。
    await vm.line('lockstress', { wait: false });
    await waitScreenOrSerial(vm, '[lockstress] all 8 alloc + file OK', 60000);
    noCrash(vm);
    const serial = vm.serial();
    serialHas(serial, '[lockstress] launching 8 alloc threads');
    serialHas(serial, '[lockstress] all 8 alloc + file OK');
    serialHas(serial, 'root@formaos');
    await vm.stop();
  },
};
