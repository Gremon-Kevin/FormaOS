// boot/test/cases/sudodbg.js — sudo spawn 链路调试：触发 + 抓 exec-dbg 文件日志
const { Vm, sleep } = require('../testlib');

module.exports = {
  name: 'sudodbg',
  desc: 'sudo cat 触发 + 抓 /State/temp/exec-dbg.txt 阶段日志',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('rm -f /State/temp/exec-dbg.txt');
    await sleep(500);
    await vm.line('sudo cat /Config/accounts/shadow');
    await sleep(4000);
    let g = await vm.vga();
    console.log('=== SCREEN: sudo 触发后 ===');
    console.log(g.text);
    await vm.line('cat /State/temp/exec-dbg.txt');
    await sleep(2000);
    g = await vm.vga();
    console.log('=== SCREEN: exec-dbg 内容 ===');
    console.log(g.text);
    await vm.line('ls -la /State/temp/');
    await sleep(1500);
    g = await vm.vga();
    console.log('=== SCREEN: /State/temp ===');
    console.log(g.text);
    await vm.stop();
  },
};
