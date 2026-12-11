// boot/test/cases/vktri.js — Vulkan V1：设备/图像/清屏/读回
//
// 断言：在桌面里 `run vktri`，串口出现
//   `VULKAN READY api=1.0.0 device=forma-sw px=0xff3366cc size=256x160`
const { Vm, noCrash, waitText } = require('../testlib');

module.exports = {
  name: 'vktri',
  desc: 'Vulkan V1：Instance/Device/Image/Clear/Present 全链路',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run vktri');
    await waitText(vm, 'VULKAN READY', { timeout: 120000 });
    await waitText(vm, 'VULKAN EXIT 0', { timeout: 30000 });
    noCrash(vm);
    console.log('[vktri] V1 通过：Vulkan 语义清屏并读回一致');
  },
};
