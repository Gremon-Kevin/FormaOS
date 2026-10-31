// rr 记录/重放的**最小可控**驱动：自己起 QEMU + 自己连 QMP，
// 确保走完整的 shutdown 路径（rrfile 的头在退出时回写）。
//
//   node boot/test/_rr_raw.js record
//   node boot/test/_rr_raw.js replay
//
// 只为验证 rrfile 能收尾/能重放，不复用 testlib 的会话复用逻辑。
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..', '..');
const QEMU = process.env.QEMU || 'qemu-system-x86_64';
const mode = process.argv[2] || 'record';
const rrfile = path.join(__dirname, 'rr.bin').replace(/\\/g, '/');
const serial = path.join(__dirname, `_rr_raw_${mode}.log`).replace(/\\/g, '/');
const port = 45700 + (process.pid % 200);
const esp = path.join(ROOT, 'boot', 'loader', 'esp').replace(/\\/g, '/');
const ovmf = path.join(ROOT, 'third_party', 'ovmf', 'OVMF.fd').replace(/\\/g, '/');
const disk = path.join(ROOT, 'disk.img').replace(/\\/g, '/');

const args = [
    '-machine', 'q35',
    '-accel', 'tcg,thread=single,tb-size=1024',
    '-cpu', 'max', '-m', '256M', '-smp', String(Number(process.env.FORMA_QEMU_SMP || 1)),
    '-drive', `if=pflash,format=raw,readonly=on,file=${ovmf}`,
    '-device', 'ich9-ahci,id=ahci',
    '-drive', `id=root,file=${disk},format=raw,if=none`,
    '-device', 'ide-hd,drive=root,bus=ahci.0',
    '-drive', `id=esp,file=fat:rw:${esp},format=raw,if=none`,
    '-device', 'qemu-xhci,id=xhci',
    '-device', 'usb-storage,drive=esp,bus=xhci.0',
    '-device', 'usb-kbd,bus=xhci.0',
    '-device', 'usb-tablet,bus=xhci.0',
    ...(process.env.FORMA_RR_SERIAL === 'null'
        ? ['-serial', 'null']
        : ['-serial', `file:${serial}`]),
    '-qmp', `tcp:127.0.0.1:${port},server,nowait`,
    '-display', 'none',
    '-no-reboot',
    '-icount', `shift=auto,rr=${mode},rrfile=${rrfile}`,
    '-rtc', 'clock=vm',
];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function connect() {
    return new Promise((resolve, reject) => {
        const s = net.connect(port, '127.0.0.1');
        s.once('connect', () => resolve(s));
        s.once('error', reject);
    });
}

function send(sock, obj) {
    sock.write(JSON.stringify(obj) + '\n');
}

(async () => {
    try { fs.unlinkSync(serial); } catch {}
    if (mode === 'record') { try { fs.unlinkSync(rrfile); } catch {} }
    const proc = spawn(QEMU, args, { stdio: ['ignore', 'ignore', 'pipe'] });
    let stderr = '';
    proc.stderr.on('data', (d) => { stderr += d.toString(); });

    let sock = null;
    for (let i = 0; i < 60 && !sock; i++) {
        try { sock = await connect(); } catch { await sleep(250); }
    }
    if (!sock) { console.log('no qmp; stderr=' + stderr.trim().slice(-600)); try { proc.kill(); } catch {} return; }
    send(sock, { execute: 'qmp_capabilities' });
    await sleep(300);
    if (mode === 'replay') {
        send(sock, { execute: 'cont' });   // 重放启动是暂停态
    }
    // 边等边看串口：出现崩溃标记就立刻收尾（日志正好停在崩溃点）。
    const budget = Number(process.env.FORMA_RR_WAIT || 25000);
    const until = Date.now() + budget;
    let crashed = false;
    while (Date.now() < until) {
        await sleep(500);
        try {
            const s = fs.readFileSync(serial, 'latin1');
            if (s.includes('KERNEL EXCEPTION') || s.includes('[IRET] BAD')) { crashed = true; break; }
            if (s.includes('FormaOS login:')) break;
        } catch {}
    }

    const serialLen = fs.existsSync(serial) ? fs.statSync(serial).size : 0;
    send(sock, { execute: 'quit' });
    // 等进程真正退出（rrfile 头在 shutdown 时回写）
    const deadline = Date.now() + 90000;
    while (Date.now() < deadline && proc.exitCode === null) await sleep(200);
    const exited = proc.exitCode !== null;
    if (!exited) { try { proc.kill(); } catch {} }

    let head = '';
    let size = 0;
    if (fs.existsSync(rrfile)) {
        const b = fs.readFileSync(rrfile);
        size = b.length;
        head = b.slice(0, 16).toString('hex');
    }
    console.log(`rr ${mode}: exited=${exited} serial=${serialLen}B rrfile=${size}B head=${head}`);
    if (stderr.trim()) console.log('qemu stderr:\n' + stderr.trim().slice(-800));
    try { sock.destroy(); } catch {}
    process.exit(0);
})();
