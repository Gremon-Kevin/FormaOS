// boot/test/cases/fpm_selftest.js — 设备端 fpm-selftest（仅测试镜像含该程序）。
const { Vm, noCrash, sleep, checkAlive } = require('../testlib');

async function send(vm, cmd, needle, ms = 120000) {
  const mark = vm.serial().length;
  vm.serialSock.write(cmd + '\n');
  const hit = (chunk) => (needle instanceof RegExp ? needle.test(chunk) : chunk.includes(needle));
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm);
    const chunk = vm.serial().slice(mark);
    if (hit(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

module.exports = {
  name: 'fpm_selftest',
  desc: 'fpm-selftest：内核 list/verify + pkgcache 安装/校验/移除',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    await sleep(3000);
    try {
      const out = await send(vm, 'fpm-selftest', 'failed');
      if (!/fpm-selftest: \d+ passed, 0 failed/.test(out)) {
        throw new Error('fpm-selftest 未全绿\n' + out);
      }
      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
