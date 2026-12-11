// kbd2 v3:重定向丢失判别 — parse vs 输入链路。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '..', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');


module.exports = {
  name: 'kbd2',
  desc: '重定向/argv 判别 v3',
  async run() {
    const vm = new Vm();
    await vm.start();
    const out = [];
    const run = async (c) => {
      try { await vm.line(c); } catch (e) { out.push('ERR: ' + e.message.slice(0, 120)); }
      const g = await vm.vga();
      out.push('$ ' + c + '\n' + g.text.split('\n').filter(l => l.trim()).slice(-4).join('\n'));
    };
    await run('echo hi > /State/r1.txt');
    await run('echo A B');
    await run('ls /State');
    await run('cat /State/r1.txt');
    await run('tail /State/.sh_history');
    fs.writeFileSync(fixture('_kbd2.log'), out.join('\n\n'));
    vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
    await sleep(4000);
    try { vm.proc.kill(); } catch {}
  },
};
