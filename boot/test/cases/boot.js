// boot/test/cases/boot.js — 冒烟：系统启动到 shell 提示符，无崩溃
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'boot',
  desc: '启动内核 → /bin/init → shell，无异常/复位',
  async run() {
    const vm = new Vm();
    await vm.start();
    const g = await vm.vga();
    noCrash(vm);
    // 引导横幅或 shell 提示应出现（不同构建横幅措辞可能不同，检多个锚点）
    const ok = g.text.includes('FormaOS') || g.text.includes('$') ||
               g.text.includes('BOOT') || g.text.includes('sh');
    if (!ok) throw new Error('未看到引导横幅/shell 提示:\n' + g.text);
    await vm.stop();
  },
};
