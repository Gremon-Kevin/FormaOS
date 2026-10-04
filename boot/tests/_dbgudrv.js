// usbdrv 用户态驱动 E2E:登录 → mount 8(USB MSC)→ ls /Volumes。
// 全程串口判读——VGA 文本内存被 framebuffer 接管后是启动横幅残影,不可信。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm({ authenticate: false });
  await vm.start();
  const t0 = Date.now();
  const waitSerial = async (re, tries, stepMs) => {
    for (let j = 0; j < tries; j++) {
      if (re.test(vm.serial())) return true;
      await sleep(stepMs);
    }
    return false;
  };
  // 登录提示出现
  if (!(await waitSerial(/\[login\] prompt/, 60, 5000))) throw new Error('no login prompt');
  console.log('LOGIN at', ((Date.now() - t0) / 1000) | 0, 's');
  // 等内核 xHCI 枚举出键盘(串口 [XHCI] hid kind=1)再打字
  if (await waitSerial(/hid kind=0x0000000000000001/, 40, 3000)) {
    console.log('KBD READY at', ((Date.now() - t0) / 1000) | 0, 's');
  } else {
    console.log('kbd not confirmed, typing anyway');
  }
  // 登录(root),全程串口确认
  await vm.type('root'); await vm.key('ret');
  if (!(await waitSerial(/Password/, 30, 2000))) throw new Error('no password prompt (serial)');
  await vm.type('root'); await vm.key('ret');
  if (!(await waitSerial(/exec \/System\/bin\/sh/, 30, 2000))) throw new Error('shell not started (serial)');
  console.log('SHELL at', ((Date.now() - t0) / 1000) | 0, 's');
  await sleep(30000); // 等 usbdrv 枚举收敛(TCG 下逐台枚举,较慢)
  // 不用 vm.line(内部等 VGA 提示符,framebuffer 接管后陈旧)——裸打字。
  // 统一盘号:0=根卷,1=AHCI 数据盘,2=USB MSC(注册顺序编号)
  await vm.type('mount 2'); await vm.key('ret');
  // 跨过 blk_request 45s 超时线;结果全看串口取证
  await sleep(55000);
  await vm.type('ls /Volumes'); await vm.key('ret');
  await sleep(10000);
  console.log('E2E DONE');
  try { await vm.stop(); } catch {}
  const fs = require('fs');
  const s = fs.readFileSync(vm.serialF, 'utf8');
  console.log('=== udrv lines:');
  console.log(s.split('\n').filter(l => /UDRV|usbdrv|VMNT|PROBE|RVO|XHCI|USB_VOL|volumes|EXCEPTION|panic|timeout/.test(l)).slice(-50).join('\n'));
})().catch(e => { console.error('FATAL:', e.message); try { vm.stop(); } catch {} process.exit(1); });
