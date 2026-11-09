// 临时诊断:启动后串口不应再出现 usbdrv / XHCI stall 日志。
const { Vm } = require('./testlib');

(async () => {
  const vm = new Vm();
  await vm.start();
  await new Promise(r => setTimeout(r, 9000));
  const s = vm.serial();
  const checks = {
    usbdrv: s.includes('[usbdrv]'),
    stall: s.includes('[XR] stall'),
    firstHID: s.includes('first HID'),
    beat: s.includes('beat'),
  };
  console.log('CHECKS ' + JSON.stringify(checks));
  await vm.stop();
})().catch(e => { console.error('DIAGERR ' + e); process.exit(1); });
