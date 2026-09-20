const { spawn } = require('child_process');

const qemu = spawn('qemu-system-x86_64', [
  '-machine','q35','-m','512M','-smp','4',
  '-drive','if=pflash,format=raw,readonly=on,file=D:/formasrc/boot/forma-boot/ovmf/OVMF.fd',
  '-device','ich9-ahci,id=ahci',
  '-drive','id=root,file=D:/formasrc/disk.img,format=raw,if=none',
  '-device','ide-hd,drive=root,bus=ahci.0',
  '-drive','id=esp,file=fat:rw:D:/formasrc/boot/forma-boot/esp,format=raw,if=none',
  '-device','qemu-xhci,id=xhci',
  '-device','usb-storage,drive=esp,bus=xhci.0',
  '-device','virtio-gpu-pci,id=gpu0',
  '-vga','none','-display','none','-serial','stdio','-nographic'
]);

let out = '';
qemu.stdout.on('data', d => { out += d.toString(); });
qemu.stderr.on('data', d => { out += d.toString(); });

// 20s: login root
setTimeout(() => qemu.stdin.write('root\n'), 20000);
// 24s: password root
setTimeout(() => qemu.stdin.write('root\n'), 24000);
// 28s: wait for shell prompt, type "s"
setTimeout(() => qemu.stdin.write('s'), 28000);
// 29s: tab
setTimeout(() => qemu.stdin.write('\t'), 29000);
// 30s: capture
setTimeout(() => {
  console.log('\n=== LAST 1200 CHARS ===');
  console.log(out.slice(-1200));
  qemu.kill();
  process.exit(0);
}, 32000);

setTimeout(() => {
  console.log('\n=== TIMEOUT ===');
  console.log(out.slice(-1200));
  qemu.kill();
  process.exit(1);
}, 42000);
