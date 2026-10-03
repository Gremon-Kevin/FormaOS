// 复现 ls /Volumes 后内核 #PF:显式 mount 8(构造孤儿目录+原位转正)→ ls。
// 附 QEMU trace(msd 状态机 + 取 TRB)定位 BOT 链停点。
const { Vm } = require('../testlib');
const fs = require('fs');

(async () => {
  const vm = new Vm({ extra: [
    '-trace', 'enable=usb_msd_cmd_submit',
    '-trace', 'enable=usb_msd_data_in',
    '-trace', 'enable=usb_msd_packet_complete',
    '-trace', 'enable=usb_xhci_fetch_trb',
    '-trace', 'file=D:/formasrc/boot/_qtrace.log',
  ] });
  try {
    await vm.start();
    await vm.line('mount 8');
    await vm.line('ls /Volumes');
    await vm.line('ls /Volumes/disk8');
    await vm.line('echo alive');
    await vm.stop();
  } catch (e) {
    console.log('ERR:', e.message.split('\n')[0]);
  }
  const s = fs.readFileSync(vm.serialF, 'utf8');
  console.log('=== crash:', /KERNEL EXCEPTION/.test(s));
  console.log(s.split('\n').filter(l => /EXCEPTION|RIP=|CR2=|auto-|recognized|probed|mount disk8|alive/.test(l)).slice(-10).join('\n'));
  const t = fs.readFileSync('D:/formasrc/boot/_qtrace.log', 'utf8');
  const tl = t.split('\n').filter(l => /msd_|fetch_trb/.test(l));
  console.log('=== trace tail:', tl.length);
  console.log(tl.slice(-24).join('\n'));
})().catch(e => { console.error('FATAL', e.message); process.exit(1); });
