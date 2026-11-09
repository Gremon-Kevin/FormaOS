// boot/test/cases/editor.js — 编辑器写文件 + 持久化（回归 BUG: 保存后 ls 崩溃 / 不持久化）
const { Vm, vgaHas, noCrash, waitVgaChange } = require('../testlib');

module.exports = {
  name: 'editor',
  desc: 'editor 写 /t.txt → Ctrl-S 保存 → Ctrl-Q 退出 → cat 读回，无崩溃',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('editor /t.txt', { wait: false });
    await vm.type('hello world');
    let before = (await vm.vga()).text;
    await vm.key('ctrl+s');
    await waitVgaChange(vm, before);
    before = (await vm.vga()).text;
    await vm.key('ctrl+q');
    await waitVgaChange(vm, before);
    // 保存退出后目录操作不应崩溃
    await vm.line('ls');
    await vm.line('cat /t.txt');
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'hello world');       // cat 读回了内容 → 持久化成功
    await vm.stop();
  },
};
