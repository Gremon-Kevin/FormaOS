// boot/test/cases/vkwindow.js — Vulkan V2：present 到 wire surface（Workbench 出窗口）
const { Vm, noCrash, waitText } = require('../testlib');

module.exports = {
  name: 'vkwindow',
  desc: 'Vulkan V2：Vulkan 图像直接 present 到 wire surface',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run vkwindow');
    await waitText(vm, 'VULKAN SURFACE READY', { timeout: 120000 });
    await waitText(vm, 'VULKAN EXIT 0', { timeout: 30000 });
    noCrash(vm);
    console.log('[vkwindow] V2 通过：3 帧 Vulkan 呈现到 wire surface');
  },
};
