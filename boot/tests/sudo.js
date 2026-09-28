// boot/tests/sudo.js — sudo exec 链路回归(std spawn socketpair 握手 + setgroups/setuid pre_exec)
const { Vm, vgaHas, vgaNotHas, noCrash, sleep, waitPrompt } = require('../testlib');

module.exports = {
  name: 'sudo',
  desc: 'sudo cat /etc/passwd:root 下 sudo 完整 spawn 链路(sockseqpacket 握手 + pre_exec)',
  async run() {
    const vm = new Vm({ reuse: false }); // 独立实例:防止复用残留画面使断言空过
    await vm.start();
    // 不用 vm.line 的 30s 等待:SIGCHLD/事件循环在重载下可能慢,给足 90s。
    // 注意:waitPrompt 必须传 previous(serial 基线),否则 serial 里早已存在
    // 的 "]$" 会让它立即返回,断言就在命令还没跑时对旧画面取景。
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('sudo cat /Config/accounts/passwd');
    await vm.key('ret');
    await waitPrompt(vm, 90000, { text: before.text, serial: beforeSerial });
    const g = await vm.vga();
    noCrash(vm);
    // cat 以 root 身份读 /Config/accounts/passwd 应输出两行账号
    vgaHas(g, 'root:x:0:0');
    vgaHas(g, 'user1:x:1000');
    vgaNotHas(g, 'cannot execute');
    vgaHas(g, '$');
    await vm.stop();
  },
};
