// boot/test/cases/udrvprobe.js — 验证用户态 PCI / IOMMU 域 / DMA / MMIO 原语
// 设备：QEMU virtio-rng-pci（vendor 0x1af4, device 0x1005），仅本用例挂载。
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'udrvprobe',
  desc: '用户态驱动原语：PCI_INFO / DOMAIN_CREATE / DMA_ALLOC / MMIO_MAP',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false, extra: ['-device', 'virtio-rng-pci'] });
    await vm.start();
    await vm.line('udrvprobe');
    let done = false;
    for (let i = 0; i < 180 && !done; i++) {
      const s = vm.serial();
      if (s.includes('udrvprobe: PASS') || s.includes('udrvprobe: FAIL')) done = true;
      await sleep(1000);
    }
    noCrash(vm);
    const s = vm.serial();
    require('fs').writeFileSync(__dirname + '/_dbg_udrvprobe.log', s);
    if (!done) throw new Error('udrvprobe 终态未出现\n' + s.split('\n').slice(-30).join('\n'));
    if (!s.includes('udrvprobe: PASS')) {
      throw new Error('udrvprobe 失败\n' + s.split('\n').filter(l => l.includes('udrvprobe')).join('\n'));
    }
    if (!s.includes('udrvprobe: lifecycle ok')) {
      throw new Error('udrvprobe 域生命周期未验证\n' + s.split('\n').filter(l => l.includes('udrvprobe')).join('\n'));
    }
    await vm.stop();
  },
};
