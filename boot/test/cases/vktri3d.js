// boot/test/cases/vktri3d.js — Vulkan V3：3D 立方体（变换/光栅化/深度测试）present 到 wire surface
const { Vm, noCrash, waitText } = require('../testlib');

module.exports = {
  name: 'vktri3d',
  desc: 'Vulkan V3：MVP 变换 + 三角形光栅化 + 深度测试',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run vktri3d');
    await waitText(vm, 'VULKAN 3D READY', { timeout: 180000 });
    // V4b：这条管线必须由 SPIR-V 模块建出来（不是内置等价程序）
    if (!vm.serial().includes('spirv=1')) {
      throw new Error('vktri3d 没有走 SPIR-V 着色器路径');
    }
    await waitText(vm, 'VULKAN EXIT 0', { timeout: 30000 });
    noCrash(vm);
    console.log('[vktri3d] V3 通过：3D 立方体光栅化并呈现');
  },
};
