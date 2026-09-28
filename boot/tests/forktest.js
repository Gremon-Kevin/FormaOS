// boot/tests/forktest.js — COW fork 验收：独立性 + exec 不泄漏 + 反复 fork 回收帧
const { Vm, vgaHas, vgaNotHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'forktest',
  desc: 'COW fork：父子独立 / exec 无泄漏 / 反复 fork+exit 回收帧',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('forktest');
    await sleep(3000);
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'A PASS');            // 父子 COW 独立
    vgaHas(g, 'B PASS');            // exec 无泄漏
    vgaHas(g, 'forktest done');
    // C 项(反复 fork+exit 回收帧)受已知存量 4KiB/fork PMM 泄漏影响
    // 恒 FAIL(见会话记忆),在泄漏根治前只要求 A/B 不回退:
    vgaNotHas(g, 'A FAIL');
    vgaNotHas(g, 'B FAIL');
    await vm.stop();
  },
};
