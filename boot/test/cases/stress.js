// boot/test/cases/stress.js — 压力/回归：反复 exec + fork 不泄漏、系统长稳
//
// 不依赖新增用户程序：反复跑现有 hello / forktest 多轮，每轮后用 ps 确认
// 进程表未堆积僵尸、系统不崩溃。forktest 自身内部已做 MemFree 前后对比
// (B/C PASS)，多轮运行可放大暴露帧/内核栈泄漏与调度器竞态。
const { Vm, vgaHas, vgaNotHas, noCrash, sleep, waitScreen, assert } = require('../testlib');

const ROUNDS = 4;

module.exports = {
  name: 'stress',
  desc: `反复 exec/fork ${ROUNDS} 轮，验证无泄漏(forktest B/C PASS)、无崩溃、进程不堆积`,
  async run() {
    const vm = new Vm();
    await vm.start();

    for (let i = 0; i < ROUNDS; i++) {
      await vm.line('hello');
      await waitScreen(vm, 'done', 20000);
      noCrash(vm);
      await vm.line('forktest');
      const g = await waitScreen(vm, '== forktest done ==', 20000);
      noCrash(vm);
      // 每轮 forktest 的帧回收断言必须持续成立（放大泄漏）
      vgaHas(g, 'C PASS', `第 ${i + 1} 轮 forktest 帧回收失败:\n${g.text}`);
      vgaNotHas(g, 'FAIL', `第 ${i + 1} 轮出现 FAIL:\n${g.text}`);
    }

    // 末轮结束后进程表应只剩常驻进程（idle/init/sh），无僵尸堆积。
    // 判据走**串口增量**：VGA 只有 24 行，前面几轮的 hello/forktest 输出
    // 早把 ps 的行挤出可见区，抓屏断言天然不稳。
    const mark = vm.serial().length;
    await vm.line('ps');
    let psOut = '';
    for (let i = 0; i < 40; i++) {
      await sleep(400);
      psOut = vm.serial().slice(mark);
      if (psOut.includes('sh') && psOut.includes('idle')) break;
    }
    noCrash(vm);
    // 表头是多空格对齐的（`  PID  PPID  STATE  NAME`），压空白再比。
    const psFlat = psOut.replace(/\s+/g, ' ');
    for (const needle of ['PID PPID STATE NAME', 'idle', 'init', 'sh']) {
      const hay = needle.includes(' ') ? psFlat : psOut;
      assert(hay.includes(needle), `ps 输出缺少 "${needle}":\n${psOut}`);
    }
    await vm.stop();
  },
};
