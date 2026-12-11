// textkit_tui — textkit 统一交互回归：分组页签、字段编辑、暂存/撤销/保存、鼠标、退出。
const { Vm, assert, noCrash, sleep } = require('../testlib');

const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / 1920)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / 1080)));
const cellX = (col) => 16 + col * 18 + 9;
const cellY = (row) => 16 + row * 34 + 17;

async function waitTail(vm, mark, needle, ms = 10000) {
  const noise = /\[(EV|XR|XH|SCHED|usbdrv|dynlinker|font|AHCI|sh|PMM|AUDIT)\][^\n]*\n/g;
  const clean = (text) => text.replace(noise, '').replace(/\[(EV|XR|XH|SCHED|PMM|AUDIT)\][^\n]*$/gm, '');
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const chunk = clean(vm.serial().slice(mark));
    if (chunk.includes(needle)) return chunk;
    await sleep(100);
  }
  return clean(vm.serial().slice(mark));
}

async function send(vm, cmd, needle, ms = 20000) {
  const mark = vm.serial().length;
  vm.serialSock.write(cmd + '\n');
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const chunk = vm.serial().slice(mark);
    if (needle.test(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

module.exports = {
  name: 'textkit_tui',
  desc: 'textkit TUI：分组页签、字段编辑、暂存斜体/保存/撤销、鼠标底栏、Ctrl-C 退出',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      // 等 login 完成、shell 行编辑器就绪，再发命令（否则首个字节会丢，
      // 命令变成 "onfig"）。
      for (let i = 0; i < 150; i++) {
        if (vm.serial().includes('root@formaos')) break;
        await sleep(200);
      }
      await sleep(300);
      await send(vm, 'echo shell-ready', /shell-ready/, 30000);
      await sleep(300);
      await send(vm, 'config fs.case_sensitive false', /case_sensitive = false/);

      const mark = vm.serial().length;
      vm.serialSock.write('config\n');
      const start = await waitTail(vm, mark, '\x1b[?1049h', 15000);
      assert(start.includes('\x1b[?1049h'), 'config 未进入 TUI');
      const title = await waitTail(vm, mark, 'Ctrl-C', 10000);
      assert(title.includes('Ctrl-C'), '底栏缺少 Ctrl-C 退出:\n' + title.slice(-1200));

      // 5=文件系统分组；Enter 进详情；Enter 打开「编辑值」。
      vm.serialSock.write('5');
      await sleep(600);
      const list = await waitTail(vm, mark, 'fs.case_sensitive', 8000);
      assert(list.includes('fs.case_sensitive'), '数字直选未切到文件系统分组');
      vm.serialSock.write('\r');
      await sleep(500);
      const promptMark = vm.serial().length;
      vm.serialSock.write('\r');
      await sleep(600);
      vm.serialSock.write('\x15');
      await sleep(200);
      for (const ch of 'true') {
        vm.serialSock.write(ch);
        await sleep(80);
      }
      await sleep(250);
      vm.serialSock.write('\r');
      // 暂存不再弹确认框，直接进入暂存态。

      const staged = await waitTail(vm, promptMark, '\x1b[3m', 8000);
      assert(staged.includes('\x1b[3m'), '暂存项未以斜体显示');
      const star = await waitTail(vm, promptMark, 'fs.case_sensitive *', 8000);
      assert(star.includes('fs.case_sensitive *'), '暂存项缺少 * 标记');

      // Ctrl-Z 撤销：确认框默认取消，按 y 确认丢弃，随后 Ctrl-C 应直接退出
      // （不再有“未保存”确认），以此证明暂存已清空。
      vm.serialSock.write('\x1a');
      await sleep(900);
      vm.serialSock.write('y');
      await sleep(900);
      const quitMark = vm.serial().length;
      vm.serialSock.write('\x03');
      const left = await waitTail(vm, quitMark, '\x1b[?1049l', 6000);
      assert(left.includes('\x1b[?1049l'), 'Ctrl-Z 后 Ctrl-C 未直接退出（暂存未清空？）');

      // 再编辑并 Ctrl-S 保存。
      const editMark = vm.serial().length;
      vm.serialSock.write('config\n');
      await waitTail(vm, editMark, '\x1b[?1049h', 15000);
      await sleep(400);
      vm.serialSock.write('5');
      await sleep(500);
      vm.serialSock.write('\r');
      await sleep(400);
      vm.serialSock.write('\r');
      await sleep(600);
      vm.serialSock.write('\x15');
      await sleep(200);
      for (const ch of 'true') {
        vm.serialSock.write(ch);
        await sleep(80);
      }
      await sleep(250);
      vm.serialSock.write('\r');
      await sleep(600);
      vm.serialSock.write('\x13');
      await sleep(1200);
      vm.serialSock.write('\x03');
      const left2 = await waitTail(vm, editMark, '\x1b[?1049l', 10000);
      assert(left2.includes('\x1b[?1049l'), 'Ctrl-C 未退出 config TUI');

      let saved = '';
      for (let i = 0; i < 3; i++) {
        saved = await send(vm, 'config fs.case_sensitive', /= true/);
        if (/= true/.test(saved)) break;
        await sleep(500);
      }
      assert(/= true/.test(saved), 'TUI 保存未持久化 fs.case_sensitive\n' + saved);

      // 鼠标：点击底栏 Ctrl-C 退出。
      const mouseMark = vm.serial().length;
      vm.serialSock.write('config\n');
      await waitTail(vm, mouseMark, '\x1b[?1049h', 15000);
      await sleep(600);
      await vm.mouseMove(absX(cellX(60)), absY(cellY(30)));
      await sleep(150);
      await vm.mouseButton(true);
      await sleep(120);
      await vm.mouseButton(false);
      const mouseExit = await waitTail(vm, mouseMark, '\x1b[?1049l', 10000);
      assert(mouseExit.includes('\x1b[?1049l'), '鼠标点击底栏 Ctrl-C 未退出');

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
