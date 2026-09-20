const { spawn } = require('child_process');
const p = spawn('qemu-system-x86_64', [
  '-machine','q35','-m','512M','-smp','4',
  '-drive','if=pflash,format=raw,readonly=on,file=D:\\formasrc\\boot\\forma-boot\\ovmf\\OVMF.fd',
  '-device','ich9-ahci,id=ahci',
  '-drive','id=root,file=D:\\formasrc\\disk.img,format=raw,if=none',
  '-device','ide-hd,drive=root,bus=ahci.0',
  '-drive','id=esp,file=fat:rw:D:\\formasrc\\boot\\forma-boot\\esp,format=raw,if=none',
  '-device','qemu-xhci,id=xhci','-device','usb-storage,drive=esp,bus=xhci.0',
  '-nographic','-serial','stdio','-display','none',
], { stdio: ['pipe','pipe','inherit'] });

let out='', stage=0, sent=0;
p.stdout.on('data', d => {
  out += d; process.stdout.write(d);
  if (stage===0 && out.includes('FormaOS login:') && sent===0) {
    sent=1; stage=1;
    setTimeout(()=>p.stdin.write('root\n'), 1000);
  } else if (stage===1 && out.includes('Password:') && sent===1) {
    sent=2; stage=2;
    setTimeout(()=>p.stdin.write('root\n'), 1000);
  } else if (stage===2 && out.includes('[DBG] lf=') && sent===2) {
    sent=3; stage=3;
    setTimeout(()=>p.stdin.write('s'), 2000);
    setTimeout(()=>p.stdin.write('\t'), 2500);
    setTimeout(()=>{console.log('\n=== DONE ===');p.kill();process.exit(0)}, 4000);
  }
});

setTimeout(()=>{console.log('\nTIMEOUT');p.kill();process.exit(1)}, 40000);
p.on('exit',()=>process.exit(0));
