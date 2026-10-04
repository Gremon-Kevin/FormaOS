// usbdrv 用户态驱动 E2E:登录 → mount 8(USB MSC)→ ls /Volumes。
// 串口取证:OWN 移交 / usbdrv 枚举 / BLK 注册 / 卷登记。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm({ authenticate: false });
  await vm.start();
  const t0 = Date.now();
  for (let i = 0; i < 60; i++) {
    await sleep(5000);
    const vga = await vm.vga();
    if (/FormaOS login/.test(vga.text || '')) {
      console.log('LOGIN at', ((Date.now() - t0) / 1000) | 0, 's');
      // 等用户态驱动枚举出键盘(串口 [XHCI] hid kind=1)再打字
      let kbdReady = false;
      for (let j = 0; j < 40; j++) {
        await sleep(3000);
        if (/hid kind=1/.test(vm.serial())) { kbdReady = true; console.log('KBD READY at', ((Date.now() - t0) / 1000) | 0, 's'); break; }
      }
      if (!kbdReady) console.log('kbd not confirmed, typing anyway');
      await vm.type('root'); await vm.key('ret');
      for (let j = 0; j < 10; j++) { await sleep(1000); const v = await vm.vga(); if (/Password/.test(v.text || '')) break; }
      await vm.type('root'); await vm.key('ret');
      for (let j = 0; j < 20; j++) { await sleep(1000); const v = await vm.vga(); if (/\$|#\s*$/.test((v.text || '').trimEnd().slice(-40))) { console.log('PROMPT'); break; } }
      await sleep(30000); // 等 usbdrv 枚举收敛(TCG 下三台设备逐台枚举,较慢)
      await vm.line('mount 8');
      await sleep(20000); // mount 的块 I/O 等驱动空闲(TCG 放大)
      await vm.line('ls /Volumes');
      console.log('E2E DONE');
      break;
    }
  }
  try { await vm.stop(); } catch {}
  const fs = require('fs');
  const s = fs.readFileSync(vm.serialF, 'utf8');
  console.log('=== udrv lines:');
  console.log(s.split('\n').filter(l => /UDRV|usbdrv|XHCI|USB_VOL|mount|volumes|EXCEPTION|panic/.test(l)).slice(-40).join('\n'));
})().catch(e => { console.error('FATAL:', e.message); process.exit(1); });
