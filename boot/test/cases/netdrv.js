// boot/test/cases/netdrv.js — 用户态 virtio-net 驱动（netdrv 服务）验收。
// 本用例挂一块 QEMU user-mode NIC；netdrv 建 IOMMU 域 + DMA 队列后，
// netstack 挂上 net0-* 环，再跑 netstd（含 egress 到 slirp 网关）。
const dgram = require('dgram');
const { Vm, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'netdrv',
  desc: '用户态 virtio-net：IOMMU 域 + DMA 队列 + netstack 环 + UDP egress',
  async run() {
    await require('../testlib').stopAllVms();
    // slirp 的 10.0.2.2:9001 会转发到宿主 127.0.0.1:9001。
    const echo = dgram.createSocket('udp4');
    await new Promise((resolve) => {
      echo.on('message', (msg, rinfo) => {
        const reply = Buffer.concat([Buffer.from('pong:'), msg]);
        echo.send(reply, rinfo.port, rinfo.address);
      });
      echo.bind(9001, '127.0.0.1', resolve);
    });

    const vm = new Vm({
      reuse: false,
      extra: [
        '-netdev', 'user,id=net0',
        // 默认走 iommu_platform：V17 的独立 IOVA 路径必须在回归里覆盖。
        // FORMA_NETDRV_IDENTITY=1 可退回旧 identity 路径做对照。
        '-device',
        'virtio-net-pci,netdev=net0' +
          (process.env.FORMA_NETDRV_IDENTITY === '1'
            ? ''
            : ',iommu_platform=on,disable-legacy=on'),
      ],
    });
    try {
      await vm.start();
      let ready = false;
      for (let i = 0; i < 120 && !ready; i++) {
        const s = vm.serial();
        if (s.includes('[netdrv] ready')) ready = true;
        await sleep(1000);
      }
      noCrash(vm);
      const s = vm.serial();
      require('fs').writeFileSync(__dirname + '/_dbg_netdrv.log', s);
      if (!ready) throw new Error('netdrv 未就绪\n' + s.split('\n').slice(-60).join('\n'));

      await vm.line('netstd');
      let done = false;
      for (let i = 0; i < 120 && !done; i++) {
        const t = vm.serial();
        if (t.includes('netstd: all green') || t.includes('[FAIL]')) done = true;
        await sleep(1000);
      }
      noCrash(vm);
      const out = vm.serial();
      require('fs').writeFileSync(__dirname + '/_dbg_netdrv.log', out);
      if (!out.includes('netstd: all green')) {
        throw new Error('netstd 未通过\n' + out.split('\n').slice(-40).join('\n'));
      }
    } finally {
      await vm.stop();
      echo.close();
    }
  },
};
