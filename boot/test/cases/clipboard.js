// clipboard — 鼠标选区 + 内部剪贴板复制。
// clipdemo 在左上角打印 SELECT-ME;USB tablet 拖选这一行,松开后 tty
// 自动写 /State/clipboard;随后 shell `clipboard` 打印出来。
const { Vm, noCrash, sleep, vgaHas, assert } = require('../testlib');

const W = 1920;
const H = 1080;
const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / W)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / H)));

module.exports = {
  name: 'clipboard',
  desc: '鼠标选区自动复制到内部剪贴板',
  async run() {
    const vm = new Vm();
    await vm.start();
    const mark = vm.serial().length;
    await vm.line('clipdemo', { wait: false });
    let ready = false;
    for (let i = 0; i < 50 && !ready; i++) {
      if (vm.serial().slice(mark).includes('CLIPDEMO: READY')) ready = true;
      await sleep(100);
    }
    assert(ready, 'clipdemo 未就绪');
    await sleep(300);

    // 文本网格:margin=16, scale=2 → cell 18x34;第 0 行、第 0..9 列。
    const y = absY(16 + 17);
    const x0 = absX(16 + 9);
    const x1 = absX(16 + 9 * 18 + 9);
    await vm.mouseMove(x0, y);
    await sleep(100);
    await vm.mouseButton(true);
    await sleep(100);
    await vm.mouseMove(x1, y);
    await sleep(100);
    await vm.mouseButton(false);
    await sleep(400);

    let done = false;
    for (let i = 0; i < 50 && !done; i++) {
      if (vm.serial().slice(mark).includes('CLIPDEMO: DONE')) done = true;
      await sleep(100);
    }
    assert(done, 'clipdemo 未退出');

    await vm.line('clipboard');
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'SELECT-ME');
    await vm.stop();
  },
};
