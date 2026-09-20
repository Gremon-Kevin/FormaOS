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

let out='';
p.stdout.on('data', d => { out+=d; process.stdout.write(d); });

// Fixed timing: system takes ~8s to reach login
setTimeout(()=>p.stdin.write('root\n'), 10000);   // username
setTimeout(()=>p.stdin.write('root\n'), 11500);   // password
setTimeout(()=>{
  // sh should be up, send s + tab
  p.stdin.write('s');
  setTimeout(()=>p.stdin.write('\t'), 500);
  setTimeout(()=>{console.log('\n=== DONE ===');p.kill();process.exit(0)}, 3000);
}, 15000);

setTimeout(()=>{console.log('\nTIMEOUT');p.kill();process.exit(1)}, 25000);
p.on('exit',()=>process.exit(0));
