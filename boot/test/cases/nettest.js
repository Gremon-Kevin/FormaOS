// boot/test/cases/nettest.js — 内核 socket ABI + loopback（N2：反射在 netstack）。
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'nettest',
  desc: 'socket ABI：bind/sendto(loopback)/recvfrom/connect + AF_UNIX',
  async run() {
    await require('../testlib').stopAllVms();
    // netstack 是唯一协议栈 owner；loopback 也在其中。给它一块 virtio-net
    // 以便 net0 环完成 attach（纯 loopback 也走同一个 netstack 循环）。
    const vm = new Vm({
      reuse: false,
      extra: [
        '-netdev', 'user,id=net0',
        '-device', 'virtio-net-pci,netdev=net0',
      ],
    });
    await vm.start();
    await vm.line('nettest', { wait: false });
    let done = false;
    for (let i = 0; i < 120 && !done; i++) {
      const s = vm.serial();
      if (s.includes('nettest: all green') || s.includes('[FAIL]')) done = true;
      await sleep(1000);
    }
    noCrash(vm);
    const s = vm.serial();
    require('fs').writeFileSync(__dirname + '/_dbg_nettest.serial.log', s);
    if (!done) throw new Error('nettest 终态未出现\n' + s.split('\n').slice(-40).join('\n'));
    if (s.includes('[FAIL]')) {
      throw new Error('nettest 失败\n' + s.split('\n').filter(l => l.includes('[FAIL]')).join('\n'));
    }
    await vm.stop();
  },
};
