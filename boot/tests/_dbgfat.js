// 诊断:FAT32 mkfs/挂载流程逐行抓屏。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm();
  await vm.start();
  const steps = [
    'ls /Volumes',
    'mkfs fat32 2',
    'ls /Volumes',
    'mount 2',
    'ls /Volumes',
    'echo fat-data > /Volumes/disk2/fatprobe.txt',
    'cat /Volumes/disk2/fatprobe.txt',
  ];
  for (const line of steps) {
    console.log('== line: [' + line + ']');
    await vm.line(line);
    const g = await vm.vga();
    const tail = g.text.trim().split('\n').slice(-5).join(' | ');
    console.log('== tail: ' + tail);
  }
  await vm.stop();
  // QEMU 退出后串口完整落盘,从文件重读(检验延迟刷出的输出)
  const fs = require('fs');
  const full = fs.readFileSync(vm.serialF, 'utf8');
  console.log('=== post-exit: fat-data seen =', full.includes('fat-data'));
  console.log(full.split('\n').filter(l => l.includes('fatprobe') || l.includes('fat-data') || l.includes('XHCI')).join('\n'));
})().catch(e => { console.error('ERR', e.message); process.exit(1); });
