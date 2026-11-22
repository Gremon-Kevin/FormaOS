// boot/test/cases/netdrv_kill.js — netdrv 崩溃隔离与热恢复：
// SIGTERM 后 sysmgr 重启 netdrv；netstack 检测到环 id 变化后重启并重新
// attach，随后 netstd（含 UDP egress 到宿主回显）必须再次全绿。
const dgram = require('dgram');
const { runKillCase } = require('../svc_kill');
const { sleep } = require('../testlib');

module.exports = {
  name: 'netdrv_kill',
  desc: 'kill netdrv：sysmgr 重启 + netstack 重挂新环 + egress 恢复',
  async run() {
    const echo = dgram.createSocket('udp4');
    await new Promise((resolve) => {
      echo.on('message', (msg, rinfo) => {
        echo.send(Buffer.concat([Buffer.from('pong:'), msg]), rinfo.port, rinfo.address);
      });
      echo.bind(9001, '127.0.0.1', resolve);
    });
    try {
      await runKillCase({
        service: 'netdrv',
        readyText: '[netdrv] ready',
        extra: ['-netdev', 'user,id=net0', '-device', 'virtio-net-pci,netdev=net0'],
        afterRestart: async (vm) => {
          let reattached = false;
          for (let i = 0; i < 120 && !reattached; i++) {
            const s = vm.serial();
            const n = (s.match(/\[netstack\] rings attached/g) || []).length;
            if (n >= 2) reattached = true;
            await sleep(500);
          }
          if (!reattached) {
            require('fs').writeFileSync(__dirname + '/_dbg_netdrv_kill.log', vm.serial());
            throw new Error('netstack 未重新 attach\n' + vm.serial().split('\n').slice(-40).join('\n'));
          }
          await vm.line('netstd');
          let ok = false;
          for (let i = 0; i < 120 && !ok; i++) {
            const s = vm.serial();
            if (s.includes('netstd: all green') || s.includes('[FAIL]')) ok = true;
            await sleep(500);
          }
          const s = vm.serial();
          if (!s.includes('netstd: all green')) {
            throw new Error('热恢复后 netstd 未通过\n' + s.split('\n').slice(-40).join('\n'));
          }
        },
      });
    } finally {
      echo.close();
    }
  },
};
