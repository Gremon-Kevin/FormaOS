// boot/tests/boottime.js — 启动各阶段耗时测量:25ms 轮询串口,给每行打时间戳。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'boottime',
  desc: '启动阶段耗时测量(串口行级时间戳)',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const t0 = Date.now();
    let seen = 0;
    const lines = [];
    let buf = '';
    const deadline = t0 + 120000;
    let done = false;
    while (!done && Date.now() < deadline) {
      await sleep(25);
      const s = vm.serial();
      if (s.length > seen) {
        buf += s.slice(seen);
        seen = s.length;
        let idx;
        while ((idx = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, idx).replace(/\r/g, '');
          buf = buf.slice(idx + 1);
          lines.push({ t: Date.now() - t0, line });
          if (line.includes('FormaOS login')) done = true;
        }
      }
    }
    // 登录进 shell,量到提示符为止(可选:注入 root 登录)
    for (const l of lines) {
      console.log(`[${String(l.t).padStart(6)}ms] ${l.line}`);
    }
    // 冻结抓飞行记录器(AHCI 门铃自旋计数 trace(22) 等)
    try { fs.unlinkSync('D:/formasrc/boot/flight_boottime.bin'); } catch {}
    vm.sock.write(JSON.stringify({
      execute: 'pmemsave',
      arguments: { val: 0xce91000, size: 0x800000, filename: 'D:/formasrc/boot/flight_boottime.bin' },
    }) + '\n');
    await sleep(2000);
    await vm.stop();
  },
};
