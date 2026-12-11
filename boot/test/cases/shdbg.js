// shdbg:签名闭包+共享页验证
const { Vm, sleep } = require('../testlib');
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '..', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');


module.exports = {
  name: 'shdbg',
  desc: '闭包/缓存生效验证',
  async run() {
    const vm = new Vm();
    await vm.start();
    const out = [];
    const run = async (c) => {
      try { await vm.line(c); } catch (e) { out.push('ERR [' + c + ']'); }
      const g = await vm.vga();
      out.push('$ ' + c + '\n' + g.text.split('\n').filter(l => l.trim()).slice(-8).join('\n'));
    };
    await run('ls -l /State/cache');
    await run('export DYNLINKER_DEBUG=true');
    await run('ls /Apps/system');
    await run('ls /Apps/system');
    // exec 基线(飞行环)
    await vm.line('echo bench1');
    await vm.line('ls /Apps/system/coreutils');
    const m = vm.serial().match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
    if (m) {
      const ringBase = parseInt(m[1], 16);
      const dump = await vm.pmem(ringBase, 4096 * 24);
      const rd = o => dump.readUInt32LE(o) >>> 0;
      const recs = [];
      for (let i = 0; i < 4096; i++) {
        const o = i * 24;
        const s = rd(o);
        if (!s || s === 0xffffffff) continue;
        recs.push({ seq: s, code: rd(o + 8), arg: rd(o + 16) });
      }
      recs.sort((a, b) => a.seq - b.seq);
      const f = c => recs.filter(r => r.code === c).map(r => r.arg);
      const st = a => a.length ? `n=${a.length} total=${(a.reduce((x, y) => x + y, 0) / 1000).toFixed(1)}ms max=${(Math.max(...a) / 1000).toFixed(1)}ms avg=${(a.reduce((x, y) => x + y, 0) / a.length / 1000).toFixed(1)}ms` : 'n=0';
      out.push('exec(24): ' + st(f(24)));
      out.push('fork(23): ' + st(f(23)));
    }
    fs.writeFileSync(fixture('_shdbg.log'), out.join('\n\n'));
    vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
    await sleep(4000);
    try { vm.proc.kill(); } catch {}
  },
};
