// virtio-net M1 验收:启动期串口应出现 "[virtio-net] ready mac=xx:..:xx"。
// 设备经 extra 挂载(user networking/slirp)。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm({
    authenticate: false,
    extra: ['-netdev', 'user,id=net0', '-device', 'virtio-net-pci,netdev=net0'],
  });
  await vm.start();
  const t0 = Date.now();
  const waitSerial = async (re, tries, stepMs) => {
    for (let j = 0; j < tries; j++) {
      if (re.test(vm.serial())) return true;
      await sleep(stepMs);
    }
    return false;
  };
  if (!(await waitSerial(/\[virtio-net\] ready mac=[0-9a-f]{2}:/, 90, 2000))) {
    console.error('FATAL: no [virtio-net] ready line');
    try { await vm.stop(); } catch {}
    process.exit(1);
  }
  const m = vm.serial().match(/\[virtio-net\] ready mac=([0-9a-f:]+)/);
  console.log('NIC READY at', ((Date.now() - t0) / 1000) | 0, 's mac=', m && m[1]);
  await sleep(3000);
  try { await vm.stop(); } catch {}
  console.log('M1 DONE');
})().catch(e => { console.error('FATAL:', e.message); process.exit(1); });
