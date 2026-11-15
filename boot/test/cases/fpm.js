// boot/test/cases/fpm.js — fpm 彻底接入 FormaOS 的端到端验证。
// 覆盖：CLI 版本、doctor 只读健康检查、/Packages 离线本地源
// install → list → remove 完整生命周期闭环。
const { Vm, noCrash, sleep, checkAlive } = require('../testlib');

// 经串口发送命令并按增量文本匹配关键输出（规避后台 beat 刷屏对提示符的干扰）。
// needle 既可是字符串（includes）也可是正则（test）。
async function send(vm, cmd, needle, ms = 30000) {
  const mark = vm.serial().length;
  vm.serialSock.write(cmd + '\n');
  const hit = (chunk) => (needle instanceof RegExp ? needle.test(chunk) : chunk.includes(needle));
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm); // QEMU 退出时立刻带 stderr 失败，不要空等超时
    const chunk = vm.serial().slice(mark);
    if (hit(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

module.exports = {
  name: 'fpm',
  desc: 'fpm 系统接入：doctor 健康 + 离线本地源 install/list/remove 闭环',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    await sleep(3000);
    try {
      const ver = await send(vm, 'fpm -V', /fpm \d+\.\d+\.\d+/);
      if (!/fpm \d+\.\d+\.\d+/.test(ver)) {
        throw new Error('fpm -V 未输出预期版本\n' + ver);
      }
      await sleep(2000);

      const doctor = await send(vm, 'fpm doctor', 'doctor: 15/15 healthy');
      if (!doctor.includes('doctor: 15/15 healthy')) {
        throw new Error('doctor 未达到 15/15 healthy\n' + doctor);
      }
      await sleep(2000);

      const installed = await send(vm, 'fpm install org.forma.hello', 'installed Forma Hello');
      if (!installed.includes('installed Forma Hello')) {
        throw new Error('本地源 install 失败\n' + installed);
      }
      await sleep(2000);

      // 用完整路径作为 needle，等待整行输出完成（避免在名称处过早返回）。
      const list = await send(vm, 'fpm list', '/Apps/user/org.forma.hello/1.0.0');
      if (!list.includes('/Apps/user/org.forma.hello/1.0.0')) {
        throw new Error('fpm list 未登记已安装实例\n' + list);
      }
      await sleep(2000);

      const removed = await send(vm, 'fpm remove org.forma.hello', 'removed Forma Hello');
      if (!removed.includes('removed Forma Hello')) {
        throw new Error('fpm remove 失败\n' + removed);
      }

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
