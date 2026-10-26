// boot/test/cases/sptest.js — std Command::spawn 全链路回归(T1-T6)
const { Vm, vgaHas, vgaNotHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'sptest',
  desc: 'std spawn 孤立测试:绝对路径/pre_exec/env_clear/继承/null/管道',
  async run() {
    const vm = new Vm({ reuse: false }); // 独立实例:防止复用残留画面使断言空过
    await vm.start();
    await vm.line('sptest');
    await sleep(25000);
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'sptest: done');
    for (const t of ['T1 absolute: OK', 'T2 pre_exec: OK', 'T3 env_clear: OK',
                     'T4 inherit: OK', 'T5 stdin-null: OK', 'T6 stdout-pipe: OK']) {
      vgaHas(g, t);
    }
    vgaNotHas(g, 'ERR');
    await vm.stop();
  },
};
