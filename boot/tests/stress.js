// boot/tests/stress.js — 压力/回归：反复 exec + fork 不泄漏、系统长稳
//
// 不依赖新增用户程序：反复跑现有 hello / forktest 多轮，每轮后用 ps 确认
// 进程表未堆积僵尸、系统不崩溃。forktest 自身内部已做 MemFree 前后对比
// (B/C PASS)，多轮运行可放大暴露帧/内核栈泄漏与调度器竞态。
const { Vm, vgaHas, vgaNotHas, noCrash, sleep, waitScreen } = require('../testlib');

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

    // 末轮结束后进程表应只剩常驻进程（idle/init/sh），无僵尸堆积
    await vm.line('ps');
    // ps 读取 /proc/process 可能触发较慢的磁盘路径；固定短延时会在
    // 命令回显后就截取 VGA，造成“缺少 idle”的假失败。
    await waitScreen(vm, 'PID PPID STATE NAME', 12000);
    await waitScreen(vm, 'idle', 12000);
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'idle');
    vgaHas(g, 'sh');
    vgaNotHas(g, 'Z ');            // 无僵尸态残留（ps 用 'Z' 表示 zombie）
    await vm.stop();
  },
};
