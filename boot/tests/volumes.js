// boot/tests/volumes.js — P1/P2 验收:/Volumes 自动挂载、卷内读写、改名、卸载/重挂、FAT32。
//
// 观测说明:QEMU -serial file 有写入缓冲,屏幕文本(串口尾)可能滞后;
// 所有断言用 waitText 轮询(最长 40s),不用单次抓屏。
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'volumes',
  desc: '/Volumes 自动挂载+卷读写+mv 改名+卸载重挂+FAT32',
  async run() {
    const vm = new Vm();
    await vm.start();

    // 轮询直到串口尾出现 needle(最长 40s)
    async function waitText(needle, timeoutMs = 40000) {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        const s = vm.serial();
        if (s.includes(needle)) return;
        await sleep(500);
      }
      throw new Error(`timeout waiting for "${needle}"\n--- serial tail ---\n${vm.serial().slice(-1500)}`);
    }

    // 1. 自动挂载生效:ls /Volumes 列出 disk1
    await vm.line('ls /Volumes');
    await waitText('disk1');

    // 2. 卷内写读
    await vm.line('echo vol-data > /Volumes/disk1/probe.txt');
    await vm.line('cat /Volumes/disk1/probe.txt');
    await waitText('vol-data');

    // 3. 改名 disk1 → data(普通 mv,内核钩子同步卷表并持久化新卷名)
    await vm.line('mv /Volumes/disk1 /Volumes/data');
    await vm.line('ls /Volumes');
    await waitText('data');

    // 4. 改名后路径仍可用
    await vm.line('cat /Volumes/data/probe.txt');
    await waitText('vol-data');

    // 5. 卸载(挂载点文件夹随之删除)
    await vm.line('unmount data');
    // 6. 重挂(卷名持久化在卷自身 → 仍叫 data)
    await vm.line('mount 1');
    await vm.line('ls /Volumes');
    await waitText('data');

    // 7. 重挂后数据持久
    await vm.line('cat /Volumes/data/probe.txt');
    await waitText('vol-data');

    // ---- P2: FAT32 mkfs / 挂载 / 读写 (disk2 = 256MB 未格式化空盘) ----
    // 8. 格式化 FAT32(全盘写 FAT/清零区,TCG 下 256MB 需数分钟)
    await vm.line('mkfs fat32 2');
    await waitText('formatted disk2 as FAT32', 420000);

    // 9. 挂载(automount 时盘无 FS 被跳过,现在手动挂)
    await vm.line('mount 2');
    await vm.line('ls /Volumes');
    await waitText('disk2');

    // 10. FAT 卷内写读
    await vm.line('echo fat-data > /Volumes/disk2/fatprobe.txt');
    await vm.line('cat /Volumes/disk2/fatprobe.txt');
    await waitText('fat-data');

    // 11. 卸载 → 重挂 → 数据持久(FAT 元数据落盘)
    await vm.line('unmount disk2');
    await vm.line('mount 2');
    await vm.line('cat /Volumes/disk2/fatprobe.txt');
    await waitText('fat-data');

    noCrash(vm);
    await vm.stop();
  },
};
