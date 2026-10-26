// boot/test/cases/volumes.js — P1/P2 验收:/Volumes 自动挂载、卷内读写、改名、卸载/重挂、FAT32。
//
// 观测纪律：断言只看**本次命令发出之后**的串口增量。此前用累计缓冲
// `s.includes(needle)`，而启动日志里就有 "usb disk1 attached"，于是
// "disk1 已挂载"永远为真、bootstrap 被跳过，后续全部级联失败。
// 另外 mkfs 打印的是小写 "fat32"，原断言写 "FAT32" 永不命中。
const { Vm, noCrash, sleep, ensureVolumeFixtures } = require('../testlib');

module.exports = {
  name: 'volumes',
  desc: '/Volumes 自动挂载+卷读写+mv 改名+卸载重挂+FAT32',
  async run() {
    // 数据盘 fixture 必须在 new Vm() 之前重置就位（testlib 只在文件存在时
    // 挂盘；每轮重置保证卷名从 disk1 开始，不受上一轮改名影响）。
    ensureVolumeFixtures();
    const vm = new Vm({ dataDisks: true });
    await vm.start();

    // 发一条命令。短命令用 vm.line 的提示符等待（命令真的跑完才返回）；
    // mkfs 这类分钟级命令传 wait=false，靠 needle 轮询串口增量判定完成。
    async function sh(cmd, needle, timeoutMs = 40000, wait = true) {
      const mark = vm.serial().length;
      await vm.line(cmd, { wait });
      if (needle === null && wait) return '';
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        const s = vm.serial().slice(mark);
        if (needle === null || s.includes(needle)) return s;
        await sleep(400);
      }
      throw new Error(
        `timeout waiting for "${needle}" after "${cmd}"\n--- serial delta ---\n` +
          vm.serial().slice(mark).slice(-1200),
      );
    }

    // 1. 自动挂载生效：ls /Volumes 列出 disk1。
    //    空白 data.img（fresh checkout 由 testlib 现建）没有文件系统，首次
    //    要在 guest 内格式化一次；已格式化则直接自动挂载。
    try {
      await sh('ls /Volumes', 'disk1', 12000);
    } catch {
      await sh('mkfs fat32 1', 'formatted disk1 as fat32', 240000, false);
      await sh('mount 1', null, 60000);
      await sh('ls /Volumes', 'disk1', 40000);
    }

    // 2. 卷内写读
    await sh('echo vol-data > /Volumes/disk1/probe.txt', null, 30000);
    await sh('cat /Volumes/disk1/probe.txt', 'vol-data', 40000);

    // 3. 改名 disk1 → data（普通 mv，内核钩子同步卷表并持久化新卷名）
    await sh('mv /Volumes/disk1 /Volumes/data', null, 40000);
    await sh('ls /Volumes', 'data', 40000);

    // 4. 改名后路径仍可用
    await sh('cat /Volumes/data/probe.txt', 'vol-data', 40000);

    // 5. 卸载（挂载点文件夹随之删除）
    await sh('unmount data', null, 40000);
    // 6. 重挂（卷名持久化在卷自身 → 仍叫 data）
    await sh('mount 1', null, 60000);
    await sh('ls /Volumes', 'data', 40000);

    // 7. 重挂后数据持久
    await sh('cat /Volumes/data/probe.txt', 'vol-data', 40000);

    // ---- P2: FAT32 mkfs / 挂载 / 读写 (disk2 = 256MB 未格式化空盘) ----
    // 8. 格式化 FAT32（全盘写 FAT/清零区，TCG 下 256MB 需数分钟）
    await sh('mkfs fat32 2', 'formatted disk2 as fat32', 900000, false);

    // 9. 挂载（automount 时盘无 FS 被跳过，现在手动挂）
    await sh('mount 2', null, 60000);
    await sh('ls /Volumes', 'disk2', 40000);

    // 10. FAT 卷内写读
    await sh('echo fat-data > /Volumes/disk2/fatprobe.txt', null, 40000);
    await sh('cat /Volumes/disk2/fatprobe.txt', 'fat-data', 40000);

    // 11. 卸载 → 重挂 → 数据持久（FAT 元数据落盘）
    await sh('unmount disk2', null, 40000);
    await sh('mount 2', null, 60000);
    await sh('cat /Volumes/disk2/fatprobe.txt', 'fat-data', 60000);

    noCrash(vm);
    await vm.stop();
  },
};
