// boot/test/cases/enosys.js — libSystem ENOSYS 桩真实现化验收
// (FIFO/timer/recvmsg/sendmsg/sendfile/splice/nice/affinity/cond_timedwait)。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

module.exports = {
  name: 'enosys',
  desc: 'ENOSYS 桩真实现化:mkfifo/timer/msg/sendfile/splice/nice/affinity',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({
      reuse: false,
      // 与 nettest 一致：loopback 也由用户态 netstack 反射，需要一块
      // virtio-net 让 net0 环完成 attach；否则 recvmsg 会永久等不到回包。
      extra: [
        '-netdev', 'user,id=net0',
        '-device', 'virtio-net-pci,netdev=net0',
      ],
    });
    await vm.start();
    await vm.line('enosys');
    // 轮询串口直到终态(串口缓冲分块刷出,单次判读会假阴性)。
    let done = false;
    for (let i = 0; i < 240 && !done; i++) {
      const s = vm.serial();
      if (s.includes('enosys: all green') || s.includes('enosys: FAIL')) done = true;
      await sleep(1000);
    }
    noCrash(vm);
    const s = vm.serial();
    fs.writeFileSync(__dirname + '/_dbg_enosys.serial.log', s);
    if (!done) throw new Error('enosys 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
    if (s.includes('[FAIL]')) throw new Error('存在 [FAIL]\n' + s.split('\n').filter(l => l.includes('[FAIL]')).join('\n'));
    await vm.stop();
  },
};
