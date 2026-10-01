// boot/tests/volumes.js — P1 验收:/Volumes 自动挂载、卷内读写、改名、卸载/重挂。
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'volumes',
  desc: '/Volumes 自动挂载+卷读写+改名+卸载重挂',
  async run() {
    const vm = new Vm();
    await vm.start();

    // 1. 自动挂载生效:ls /Volumes 列出 disk1
    await vm.line('ls /Volumes');
    let g = await vm.vga();
    vgaHas(g, 'disk1');

    // 2. 卷内写读
    await vm.line('echo vol-data > /Volumes/disk1/probe.txt');
    await vm.line('cat /Volumes/disk1/probe.txt');
    g = await vm.vga();
    vgaHas(g, 'vol-data');

    // 3. 改名 disk1 → data(普通 mv,内核钩子同步卷表并持久化新卷名)
    await vm.line('mv /Volumes/disk1 /Volumes/data');
    await vm.line('ls /Volumes');
    g = await vm.vga();
    vgaHas(g, 'data');

    // 4. 改名后路径仍可用
    await vm.line('cat /Volumes/data/probe.txt');
    g = await vm.vga();
    vgaHas(g, 'vol-data');

    // 5. 卸载(挂载点文件夹随之删除)
    await vm.line('unmount data');
    await vm.line('ls /Volumes');
    g = await vm.vga();
    // 6. 重挂(应保留上次改的卷名 data —— 卷名持久化在卷自身)
    await vm.line('mount 1');
    await vm.line('ls /Volumes');
    g = await vm.vga();
    vgaHas(g, 'data');

    // 7. 重挂后数据持久
    await vm.line('cat /Volumes/data/probe.txt');
    g = await vm.vga();
    vgaHas(g, 'vol-data');

    noCrash(vm);
    await vm.stop();
  },
};
