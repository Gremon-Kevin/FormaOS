// 最小 GDB RSP 客户端（QEMU gdbstub），用于"外部断点/观察点"取证。
//
// 为什么需要：内核自己的崩溃转储只能看"崩的那一刻"，而我们要抓的是**写坏
// 发生的那一次写**。gdbstub 支持硬件观察点（Z2/Z3/Z4，映射到 x86 的
// DR0..DR3），可以在"写某个地址"时立刻停住并给出 RIP ——那是唯一能直接
// 指名写入者的手段，且不需要重编译 QEMU。
//
// 用法（QEMU 需带 `-s`）：
//   node boot/test/rsp.js <port> regs
//   node boot/test/rsp.js <port> wp <addr-hex> [len]
//   node boot/test/rsp.js <port> bp <addr-hex>
const net = require('net');

function checksum(s) {
    let sum = 0;
    for (let i = 0; i < s.length; i++) sum = (sum + s.charCodeAt(i)) & 0xff;
    return sum.toString(16).padStart(2, '0');
}

class Rsp {
    constructor(sock) {
        this.sock = sock;
        this.buf = '';
        this.waiters = [];
        sock.on('data', (d) => {
            this.buf += d.toString('latin1');
            this._drain();
        });
    }
    _drain() {
        // 处理 ack 与 $...#xx 包
        for (;;) {
            const start = this.buf.indexOf('$');
            if (start < 0) {
                this.buf = '';
                return;
            }
            const end = this.buf.indexOf('#', start);
            if (end < 0 || this.buf.length < end + 3) return;
            const payload = this.buf.slice(start + 1, end);
            this.buf = this.buf.slice(end + 3);
            const w = this.waiters.shift();
            if (w) w(payload);
        }
    }
    send(payload) {
        return new Promise((resolve) => {
            this.waiters.push(resolve);
            this.sock.write(`$${payload}#${checksum(payload)}`);
        });
    }
    async cmd(payload) {
        return this.send(payload);
    }
}

function connect(port) {
    return new Promise((resolve, reject) => {
        const s = net.connect(port, '127.0.0.1');
        s.once('connect', () => resolve(new Rsp(s)));
        s.once('error', reject);
        setTimeout(() => reject(new Error('rsp connect timeout')), 5000);
    });
}

function hex(n) {
    return BigInt(n).toString(16);
}

(async () => {
    const port = Number(process.argv[2] || 1234);
    const mode = process.argv[3] || 'regs';
    const rsp = await connect(port);
    await rsp.cmd('qSupported:multiprocess+;swbreak+;hwbreak+;xmlRegisters=i386');
    const stop = await rsp.cmd('?');
    console.log('stop-reason=' + stop);
    if (mode === 'regs') {
        const g = await rsp.cmd('g');
        console.log('regs-bytes=' + g.length / 2);
        const rd = (i) => BigInt('0x' + (g.slice(i * 16, i * 16 + 16).match(/../g).reverse().join('') || '0'));
        // x86_64 顺序：rax,rbx,rcx,rdx,rsi,rdi,rbp,rsp,r8..r15,rip,eflags,cs,ss,...
        console.log('rip=0x' + rd(16).toString(16));
        console.log('rsp=0x' + rd(7).toString(16));
        console.log('cr3?=' + (await rsp.cmd('p43')).slice(0, 32));
    } else if (mode === 'bp' || mode === 'wp') {
        const addr = BigInt('0x' + process.argv[4]);
        const len = Number(process.argv[5] || 4);
        const z = mode === 'bp' ? 'Z1' : 'Z2';
        const r = await rsp.cmd(`${z},${hex(addr)},${len.toString(16)}`);
        console.log(`${z}@0x${addr.toString(16)} -> ${r || '(ok)'}`);
        const cont = await rsp.cmd('vCont;c');
        console.log('stopped: ' + cont);
        const g = await rsp.cmd('g');
        const rd = (i) => BigInt('0x' + (g.slice(i * 16, i * 16 + 16).match(/../g).reverse().join('') || '0'));
        console.log('HIT rip=0x' + rd(16).toString(16) + ' rsp=0x' + rd(7).toString(16));
    }
    rsp.sock.destroy();
    process.exit(0);
})().catch((e) => {
    console.error('rsp error: ' + e.message);
    process.exit(1);
});
