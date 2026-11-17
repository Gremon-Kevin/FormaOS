// boot/test/cases/fpm_pending.js — PendingUninstall + reaper 端到端。
const { Vm, noCrash, sleep, checkAlive } = require('../testlib');

async function send(vm, cmd, needle, ms = 30000) {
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
  name: 'fpm_pending',
  desc: 'fpm PendingUninstall：运行中 remove → SIGTERM → 进程退出后 reaper 注销条目',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    await sleep(3000);
    try {
      const installed = await send(vm, 'fpm install a.k', 'installed K');
      if (!installed.includes('installed K')) {
        throw new Error('测试 bundle 安装失败\n' + installed);
      }
      await sleep(1500);

      const running = await send(vm, 'run fpm run a.k w', 'fpm-ki4: wait mode');
      if (!running.includes('fpm-ki4: wait mode')) {
        throw new Error('测试 bundle 未启动\n' + running);
      }
      await sleep(2000);

      const removed = await send(vm, 'fpm remove a.k', 'pending:');
      if (!removed.includes('removed K') || !removed.includes('pending:')) {
        throw new Error('运行中 remove 未进入 PendingUninstall\n' + removed);
      }

      await sleep(9000);
      const after = await send(vm, 'fpm info a.k', 'bundle not found');
      if (!after.includes('bundle not found')) {
        throw new Error('reaper 未注销 pending 条目\n' + after);
      }

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
