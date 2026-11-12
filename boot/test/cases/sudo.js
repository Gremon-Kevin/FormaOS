// boot/test/cases/sudo.js — sudo exec 链路回归(std spawn socketpair 握手 + setgroups/setuid pre_exec)
const { Vm, vgaHas, vgaNotHas, noCrash, waitScreen, promptOk } = require('../testlib');

module.exports = {
  name: 'sudo',
  desc: 'sudo cat /etc/passwd:root 下 sudo 完整 spawn 链路(sockseqpacket 握手 + pre_exec)',
  async run() {
    const vm = new Vm({ reuse: false }); // 独立实例:防止复用残留画面使断言空过
    await vm.start();
    // 不用 vm.line 的 30s 等待:SIGCHLD/事件循环在重载下可能慢,给足 90s。
    // 2026-10-21:waitPrompt(提示符计数)在全量连跑时存在"计数已 +1、cat
    // 输出尚未进 VGA 镜像"的竞态——root:x:0:0 断言对空画面取景。改为直接
    // 等待内容标记,VGA+串口细节由 waitScreen 超时错误携带。
    await vm.type('sudo cat /Config/accounts/passwd');
    await vm.key('ret');
    const g = await waitScreen(vm, 'root:x:0:0', 90000);
    noCrash(vm);
    // cat 以 root 身份读 /Config/accounts/passwd 应输出两行账号
    vgaHas(g, 'root:x:0:0');
    vgaHas(g, 'user1:x:1000');
    vgaNotHas(g, 'cannot execute');
    // 提示符认 Powerline（sh 默认，结尾没有 `#`），见 0005 §12.69。
    promptOk(g);
    await vm.stop();
  },
};
