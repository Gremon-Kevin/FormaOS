// boot/test/cases/sudo2.js — sudo spawn 链路调试：spawntest + sudo cat + exec-dbg
const { Vm, waitPrompt, sleep } = require('../testlib');

module.exports = {
  name: 'sudo2',
  desc: 'spawntest + sudo cat + exec-dbg 文件',
  async run() {
    const vm = new Vm();
    await vm.start();
    await waitPrompt(vm, 60000);
    await vm.line('spawntest');
    await sleep(3000);
    let g = await vm.vga();
    console.log('=== S1 spawntest ===');
    console.log(g.text.split('[BOOT] PMM initialized').pop());
    await vm.line('sudo cat /Config/accounts/shadow');
    await sleep(3000);
    g = await vm.vga();
    console.log('=== S2 sudo cat ===');
    console.log(g.text.split('[dbg] A logger').shift());
    console.log('[dbg] A logger' + g.text.split('[dbg] A logger').pop());
    await vm.line('cat /State/temp/exec-dbg.txt');
    await sleep(1500);
    g = await vm.vga();
    console.log('=== S3 exec-dbg ===');
    console.log(g.text);
    await vm.stop();
  },
};
