// boot/test/cases/editor.js — 编辑器写文件 + 持久化（回归 BUG: 保存后 ls 崩溃 / 不持久化）
const { Vm, vgaHas, noCrash, waitVgaChange, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'editor',
  desc: 'editor 写 /t.txt → Ctrl-S 保存 → Ctrl-Q 退出 → cat 读回，无崩溃',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('edit /t.txt', { wait: false });
    // 必须等编辑器真正接管终端再输入：sh 为子进程保留了 ICANON，编辑器
    // 启动前的按键会被行规程攒到回车，永远交不到 read_key()（现象：
    // 输入没反应、Ctrl-Q 退不出）。备用屏幕序列是"已接管"的可靠标志。
    await waitScreenOrSerial(vm, '\x1b[?1049h', 20000);
    await vm.type('hello world');
    // 等编辑器把整行渲染出来再保存：`type()` 只保证字节写进串口，tty→pty→
    // 编辑器这条链是异步的；立刻发 Ctrl-S 会把**还没到达的字符**存丢
    // （实测存成 "hllo"，`cat` 断言因此假失败）。
    try {
      await waitScreenOrSerial(vm, 'hello world', 10000);
    } catch (_) {
      // 超时就继续：保存断言会给出更具体的失败信息。
    }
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
