// boot/test/cases/wirepair.js — SYS_PORT_PEER 验收：fork 两个进程同时连 svc:ui，
// 各自连发 SYNC，服务端必须把每条回复投回**发起者**的 event port。
// 串话时 payload 会拿到对方 tag，用例直接 FAIL。
const { Vm, vgaHas, noCrash, waitText } = require('../testlib');

module.exports = {
  name: 'wirepair',
  desc: 'SYS_PORT_PEER：双客户端并发 SYNC，回复按消息发送者路由，不串话',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run wirepair');
    await waitText(vm, 'WIRE PAIR: PASS', { timeout: 120000 });
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'WIRE PAIR: PASS');
    vgaHas(g, 'WIRE PAIR CHILD: PASS');
    await vm.stop();
  },
};
