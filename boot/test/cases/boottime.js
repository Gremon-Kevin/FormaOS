// boot/test/cases/boottime.js — 启动墙钟耗时测量(2026-10-14 方法论定稿)。
//
// testlib vm.start() 默认 authenticate=true——boot+登录+waitPrompt 全发生在
// start() 内,t0 在 start() 之后会把行戳塌缩。可信墙钟法:
//   1. authenticate:false → start() 仅拉起 QEMU(QMP 握手即返回);
//   2. t0 = QEMU spawn 前;提示符墙钟真值 = waitScreen(VGA B8000 轮询,
//      -vga std 下实时)判 'FormaOS login';
//   3. 串口行序只作参考(串口 file: 后端 CRT 缓冲 ~4KB,行戳偏晚),
//      阶段真值以 guest 侧单调钟面包屑为准([init]/[sysmgr] t=、
//      [dynlk] ms=、[font] io/parse ms、[BOOT] timing 等)。
const { Vm, sleep, waitScreen } = require('../testlib');
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '..', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');


module.exports = {
  name: 'boottime',
  desc: '启动墙钟耗时(到 login 提示符)+ 串口面包屑全量转储',
  async run() {
    const t0 = Date.now();
    const vm = new Vm({ reuse: false, authenticate: false });
    await vm.start();
    console.log(`[boottime] QMP start: ${Date.now() - t0}ms`);

    // 到提示符为止:VGA 轮询(waitScreen 用 pmemsave B8000,实时)。
    await waitScreen(vm, 'FormaOS login', 240000);
    const tPrompt = Date.now() - t0;
    console.log(`[boottime] QEMU spawn -> login prompt (wall): ${tPrompt}ms`);

    // 串口落盘 + 全量转储(行序 + guest 侧 ms 面包屑)。
    await sleep(1000);
    const serial = vm.serial();
    try {
      fs.writeFileSync(fixture('_boottime_serial.log'), serial);
      console.log('[boottime] serial -> boot/_boottime_serial.log');
    } catch (e) {
      console.log(`[boottime] serial dump failed: ${e.message}`);
    }
    console.log('--- serial (full) ---');
    console.log(serial);
    await vm.stop();
    console.log(`[boottime] done: prompt wall=${tPrompt}ms`);
  },
};
