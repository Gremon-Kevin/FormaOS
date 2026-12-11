// editor_highlight — 验证 editor 对常见文件类型做逐行语法高亮。
const { Vm, assert, noCrash, sleep } = require('../testlib');

async function waitSerial(vm, mark, needle, ms = 10000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const chunk = vm.serial().slice(mark);
    if (chunk.includes(needle)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

module.exports = {
  name: 'editor_highlight',
  desc: 'editor 对 .rs 文件做语法高亮（关键字使用独立 SGR 颜色），Ctrl-C 正常退出',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      await sleep(3000);
      await vm.line('echo "fn main() { let x = 1; }" > /h.rs', { wait: false });
      await sleep(500);
      const mark = vm.serial().length;
      vm.serialSock.write('editor /h.rs\n');
      const entered = await waitSerial(vm, mark, '\x1b[?1049h', 15000);
      assert(entered.includes('\x1b[?1049h'), 'editor 未进入 TUI');
      const status = await waitSerial(vm, mark, 'Ln 1, Col 1', 10000);
      assert(status.includes('Ln 1, Col 1'), 'editor 未渲染状态行');
      await sleep(800);
      const rendered = vm.serial().slice(mark);
      // 语法高亮会在 token 之间插入 SGR，先去掉转义再匹配整行文本。
      const plain = rendered.replace(/\x1b\[[0-9;]*m/g, '');
      assert(plain.includes('fn main'), 'editor 未渲染文件内容');
      // Theme::dark().syntax_keyword = RGB(198,120,221)。
      assert(
        rendered.includes('38;2;198;120;221'),
        'editor 未对 Rust 关键字着色:\n' + rendered.slice(-1200)
      );
      vm.serialSock.write('\x03');
      const left = await waitSerial(vm, mark, '\x1b[?1049l', 10000);
      assert(left.includes('\x1b[?1049l'), 'editor 未退出 TUI');
      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
