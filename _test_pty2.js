const { spawn } = require('child_process');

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
  '-nographic', '-serial', 'stdio', '-display', 'none',
];

const p = spawn(qemu, args, { stdio: ['pipe', 'pipe', 'inherit'] });
let out = '';
let step = 0;
let seen = { login: 0, pass: 0 };

setTimeout(() => { console.log('TIMEOUT\n'+out.slice(-2000)); p.kill(); process.exit(1); }, 40000);

p.stdout.on('data', (d) => {
  out += d.toString();
  process.stdout.write(d);
  if (step === 0 && out.endsWith('FormaOS login: ')) {
    step = 1;
    setTimeout(() => p.stdin.write('root\r\n'), 800);
  } else if (step === 1 && out.endsWith('Password: ')) {
    step = 2;
    setTimeout(() => p.stdin.write('root\r\n'), 800);
  } else if (step === 2 && out.includes('[DBG] lf=')) {
    step = 3;
    setTimeout(() => p.stdin.write('s'), 1500);
    setTimeout(() => p.stdin.write('\t'), 2200);
  } else if (step === 3) {
    setTimeout(() => { console.log('\n=== DONE ==='); p.kill(); process.exit(0); }, 3000);
  }
});
p.on('exit', () => process.exit(0));
