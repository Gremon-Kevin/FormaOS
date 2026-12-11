// sysmgr_order — sysmgr 详情页启动顺序暂存 + 日志页 Ctrl-K 清空。
// 注：sysmgr 每轮循环都会重读服务列表，键盘响应约 1s/键，测试按 1.5s 步进。
const { Vm, assert, noCrash, sleep } = require('../testlib');

const KEY_GAP = 1500;

async function waitSerial(vm, mark, needle, ms = 20000) {
  const match = (text) =>
    typeof needle === 'string' ? text.includes(needle) : needle.test(text);
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const chunk = vm.serial().slice(mark);
    if (match(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

async function key(vm, bytes, gap = KEY_GAP) {
  vm.serialSock.write(bytes);
  await sleep(gap);
}

async function enterSysmgr(vm) {
  const mark = vm.serial().length;
  vm.serialSock.write('LC_ALL=C sysmgr\n');
  const start = await waitSerial(vm, mark, '\x1b[?1049h', 15000);
  assert(start.includes('\x1b[?1049h'), 'sysmgr 未进入 TUI');
  const title = await waitSerial(vm, mark, /System Manager|系统管理器/, 15000);
  assert(
    /System Manager|系统管理器/.test(title),
    'sysmgr 列表未渲染:\n' + title.slice(-800)
  );
  return mark;
}

async function openFirstDetail(vm) {
  const mark = vm.serial().length;
  vm.serialSock.write('\r');
  // 详情页有 ASCII 字段名与路径；中文标题在串口上可能被内核日志拆断。
  const tail = await waitSerial(vm, mark, /owner|State\/services/, 15000);
  assert(
    /owner|State\/services/.test(tail),
    '详情页未渲染:\n' + tail.slice(-1200)
  );
  return tail;
}

module.exports = {
  name: 'sysmgr_order',
  desc: 'sysmgr 详情页 order 暂存；日志页 Ctrl-K 确认后清空',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await sleep(3000);

      // 1) order 暂存：详情 → ↓×3 到“启动顺序” → Enter 打开输入框 → 输入新值。
      const mark = await enterSysmgr(vm);
      await openFirstDetail(vm);
      for (let i = 0; i < 3; i++) await key(vm, '\x1b[B');
      await key(vm, '\r');
      const stagedMark = vm.serial().length;
      vm.serialSock.write('\x15'); // Ctrl-U 清空
      vm.serialSock.write('30');
      await key(vm, '\r');
      const staged = await waitSerial(vm, stagedMark, /order=30/, 20000);
      assert(/order=30/.test(staged), 'Enter 未暂存启动顺序:\n' + staged.slice(-1200));
      // 暂存后消息行带 Ctrl-S 保存提示（中文在串口上会被内核日志拆断，用 ASCII 断言）。
      const unsaved = await waitSerial(vm, stagedMark, /Ctrl-S/, 20000);
      assert(/Ctrl-S/.test(unsaved), 'order 暂存后未提示保存:\n' + unsaved.slice(-1200));

      // 有暂存时 Ctrl-C 必须先确认：2 秒内不应退出，按 y 后才退出。
      const quitMark = vm.serial().length;
      vm.serialSock.write('\x03');
      await sleep(2500);
      assert(
        !vm.serial().slice(quitMark).includes('\x1b[?1049l'),
        '有 order 暂存时 Ctrl-C 未弹确认'
      );
      vm.serialSock.write('y');
      const left = await waitSerial(vm, mark, '\x1b[?1049l', 15000);
      assert(left.includes('\x1b[?1049l'), '确认后 sysmgr 未退出');

      // 2) 日志清空：详情 → ↓×4 到“日志” → Enter → Enter 进入日志页 → Ctrl-K。
      await enterSysmgr(vm);
      await openFirstDetail(vm);
      for (let i = 0; i < 4; i++) await key(vm, '\x1b[B');
      await key(vm, '\r');
      const logsMark = vm.serial().length;
      vm.serialSock.write('\r');
      const logs = await waitSerial(vm, logsMark, 'Ctrl-K', 20000);
      assert(logs.includes('Ctrl-K'), '日志页缺少 Ctrl-K 清空提示:\n' + logs.slice(-1200));

      const clearMark = vm.serial().length;
      vm.serialSock.write('\x0b');
      // 确认框按钮以 ASCII 方括号绘制；中文标题在串口上可能被拆断。
      const confirm = await waitSerial(vm, clearMark, '[ ', 20000);
      assert(confirm.includes('[ '), 'Ctrl-K 未弹清空确认:\n' + confirm.slice(-1200));
      vm.serialSock.write('y');
      await sleep(2000);
      assert(
        !vm.serial().slice(clearMark).includes('panic'),
        '清空日志后程序崩溃'
      );

      const escMark = vm.serial().length;
      await key(vm, '\x1b', 2500);
      await key(vm, '\x1b', 2500);
      let out = '';
      for (let i = 0; i < 5 && !out.includes('\x1b[?1049l'); i++) {
        vm.serialSock.write('\x03');
        out = await waitSerial(vm, escMark, '\x1b[?1049l', 6000);
      }
      assert(out.includes('\x1b[?1049l'), 'sysmgr 未正常退出');
      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
