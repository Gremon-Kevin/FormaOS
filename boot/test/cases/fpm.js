// boot/test/cases/fpm.js — fpm 随镜像进入 /System/bin 的冒烟验证。
// 覆盖：动态链接器加载、std runtime、CLI 参数解析与版本输出。
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'fpm',
  desc: 'fpm -V：/System/bin/fpm 可执行并输出版本',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    const mark = vm.serial().length;
    await vm.line('fpm -V');
    let text = '';
    for (let i = 0; i < 60; i++) {
      text = vm.serial().slice(mark);
      if (/fpm \d+\.\d+\.\d+/.test(text)) break;
      await sleep(500);
    }
    noCrash(vm);
    if (!/fpm \d+\.\d+\.\d+/.test(text)) {
      throw new Error('fpm -V 未输出预期版本\n' + text.split('\n').slice(-30).join('\n'));
    }
    await vm.stop();
  },
};
