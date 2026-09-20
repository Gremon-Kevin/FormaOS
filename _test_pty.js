const { spawn } = require('child_process');
const fs = require('fs');

const qemu = 'qemu-system-x86_64';
const args = [
  '-machine', 'q35', '-m', '512M', '-smp', '4',
  '-drive', 'if=pflash,format=raw,readonly=on,file=D:\\formasrc\\boot\\forma-boot\\ovmf\\OVMF.fd',
  '-device', 'ich9-ahci,id=ahci',
  '-drive', 'id=root,file=D:\\formasrc\\disk.img,format=raw,if=none',
  '-device', 'ide-hd,drive=root,bus=ahci.0',
  '-drive', 'id=esp,file=fat:rw:D:\\formasrc\\boot\\forma-boot\\esp,format=raw,if=none',
  '-device', 'qemu-xhci,id=xhci',
  '-device', 'usb-storage,drive=esp,bus=xhci.0',
  '-nographic',
  '-serial', 'stdio',
  '-display', 'none',
];

const p = spawn(qemu, args, { stdio: ['pipe', 'pipe', 'inherit'] });
let out = '';
let step = 0;
let timeout = setTimeout(() => {
  console.log('TIMEOUT');
  p.kill();
  process.exit(1);
}, 30000);

p.stdout.on('data', (d) => {
  out += d.toString();
  process.stdout.write(d);
  // Wait for login prompt
  if (out.includes('FormaOS login:') && step === 0) {
    step = 1;
    setTimeout(() => p.stdin.write('root\n'), 500);
  } else if (out.includes('Password:') && step === 1) {
    step = 2;
    setTimeout(() => p.stdin.write('root\n'), 500);
  } else if (out.includes('[DBG] lf=') && step === 2) {
    step = 3;
    setTimeout(() => {
      p.stdin.write('s');
      setTimeout(() => p.stdin.write('\t'), 200);
    }, 1000);
  } else if (out.includes('[DBG] lf=') && step === 3) {
    // already sent tab, wait for completion list
    setTimeout(() => {
      console.log('\n=== TEST DONE ===');
      p.kill();
      process.exit(0);
    }, 2000);
  }
});

p.on('exit', () => process.exit(0));
