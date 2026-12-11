// boot/test/cases/shaderprobe.js — V4b：SPIR-V 模块 + 解释执行（常量片元着色器）
const { Vm, noCrash, waitText } = require('../testlib');

module.exports = {
  name: 'shaderprobe',
  desc: 'Vulkan V4b：vkCreateShaderModule 等价路径——解析 SPIR-V 并用解释器执行',
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    await vm.runInDesktop('run shaderprobe');
    await waitText(vm, 'SPIRV SHADER READY', { timeout: 180000 });
    const serial = vm.serial();
    // 输出像素必须严格等于着色器里的常量色（不要只信 READY 这行）
    const m = serial.match(/px=0x([0-9a-fA-F]{8}).*expect=0x([0-9a-fA-F]{8})/);
    if (!m) throw new Error('串口里没有 SPIR-V 像素读数');
    if (parseInt(m[1], 16) !== parseInt(m[2], 16)) {
      throw new Error(`着色器输出 ${m[1]} 与常量色 ${m[2]} 不一致`);
    }
    await waitText(vm, 'SPIRV EXIT 0', { timeout: 30000 });
    noCrash(vm);
    console.log(`[shaderprobe] SPIR-V 管线通过：px=0x${m[1]}`);
  },
};
