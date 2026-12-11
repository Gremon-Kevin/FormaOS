// boot/test/cases/bootprobe.js — shell 特性回归:输出重定向到 /State/p*.txt,
// 末尾逐个 cat 回控制台并抓屏取证(写穿内核 + QMP quit 保落盘)。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '..', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');


function rec(vm, tag) {
  // 取串口尾部而不是 vm.vga()：vga() 每次要 pmemsave 8MB framebuffer，
  // 连续 12 次会把 QMP/send-key 管线拖垮，后续 vm.line 假超时（本用例曾
  // 稳定在 200s 处超时）。串口是 append-only 的权威文本，且零成本。
  const lines = vm.serial().split('\n').filter(l => l.trim()).slice(-22).join('\n');
  fs.appendFileSync(fixture('_probe_results.log'), '--- ' + tag + ' ---\n' + lines + '\n');
}

module.exports = {
  name: 'bootprobe',
  desc: 'shell 特性回归(重定向取证)',
  async run() {
    const vm = new Vm();
    await vm.start();
    const cmds = [
      'echo a | wc -l | cat > /State/p1.txt 2> /State/e1.txt',
      'echo one > /State/p2a.txt ; echo two > /State/p2b.txt 2> /State/e2b.txt',
      'echo ok > /State/p3a.txt && echo and-too > /State/p3b.txt 2> /State/e3.txt',
      'false > /State/p4x.txt || echo or-ran > /State/p4.txt 2> /State/e4.txt',
      'echo "a b  c" | wc -w > /State/p5.txt',
      'echo ~ > /State/p6.txt 2> /State/e6.txt',
      'echo /Apps/system/* | wc -w > /State/p7.txt',
      'sleep 1 > /State/p8x.txt &',
      'jobs > /State/p8.txt',
      'false > /State/p9x.txt ; echo $? > /State/p9.txt',
      'echo done-marker > /State/p10.txt 2> /State/e10.txt',
    ];
    fs.writeFileSync(fixture('_probe_results.log'), '');
    for (const c of cmds) {
      await vm.line(c);
    }
    const dumps = ['p1', 'p2b', 'p3b', 'p4', 'p5', 'p6', 'p7', 'p9', 'p10', 'e2b', 'e6', 'e10'];
    for (const d of dumps) {
      await vm.line('echo MARK' + d + ' $(cat /State/' + d + '.txt)');
      await rec(vm, d);
    }
    // QMP quit:QEMU 优雅退出,宿主侧块缓存刷盘后再取证
    vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
    await sleep(4000);
    try { vm.proc.kill(); } catch {}
  },
};
