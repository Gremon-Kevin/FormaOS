// 诊断:三盘启动,登录流程逐点抓串口。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm();
  await vm.start();
  console.log('== started');
  for (let i = 0; i < 12; i++) {
    await sleep(5000);
    const s = vm.serial();
    const tail = s.trim().split('\n').slice(-4).join(' | ');
    console.log(`== t+${(i + 1) * 5}s: ${tail}`);
    if (s.includes('root@formaos')) break;
  }
  const s = vm.serial();
  console.log('=== full serial (AHCI/volumes/mount/login lines) ===');
  console.log(s.split('\n').filter(l => /AHCI|volumes|mount|login|tty|sysmgr|RedoxFS|MOUNT/.test(l)).join('\n'));
  await vm.stop();
  // QEMU 退出后串口文件才完整落盘——从磁盘重读
  const fs = require('fs');
  const full = fs.readFileSync(vm.serialF, 'utf8');
  console.log('=== post-exit XHCI lines ===');
  console.log(full.split('\n').filter(l => l.includes('XHCI')).join('\n'));
})().catch(e => { console.error('ERR', e.message); process.exit(1); });
