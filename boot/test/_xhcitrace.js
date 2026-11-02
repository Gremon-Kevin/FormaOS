// xHCI trace 取样：用 QEMU 自己的 trace 点看"HID 中断 IN 到底发生了什么"。
//
// 内核侧只能看到"没有完成事件"；QEMU 侧能看到：门铃有没有被敲、TRB 有没有
// 被取、传输是 NAK 还是错误、事件有没有入队。这是"HID 静默"唯一能拿到
// 外部证据的地方。
//
// 用法：FORMA_RUN_IDX=n node boot/test/_xhcitrace.js
// 输出：boot/test/_xtr_<idx>.log（串口尾部）+ _xtr_<idx>.trace（trace）
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');

const TRACE_EVENTS = [
    'usb_xhci_doorbell_write',
    'usb_xhci_ep_kick',
    'usb_xhci_ep_state',
    'usb_xhci_fetch_trb',
    'usb_xhci_queue_event',
    'usb_xhci_xfer_start',
    'usb_xhci_xfer_success',
    'usb_xhci_xfer_nak',
    'usb_xhci_xfer_retry',
    'usb_xhci_xfer_error',
];

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const smp = Number(process.env.FORMA_QEMU_SMP || 2);
    const traceFile = path.join(__dirname, `_xtr_${idx}.trace`).replace(/\\/g, '/');
    try { fs.unlinkSync(traceFile); } catch {}
    const extra = [];
    for (const e of TRACE_EVENTS) extra.push('-trace', e);
    extra.push('-D', traceFile);

    const vm = new Vm({ smp, authenticate: false, extra });
    await vm.start();
    const waitFor = async (needle, ms) => {
        const end = Date.now() + ms;
        while (Date.now() < end) {
            if (vm.serial().includes(needle)) return 'serial';
            try {
                const scr = await vm.vga();
                if (scr.text.includes(needle)) return 'screen';
            } catch {}
            await sleep(100);
        }
        return null;
    };
    const t0 = Date.now();
    const prompt = await waitFor('FormaOS login:', 90000);
    let stage = prompt ? 'prompt' : 'no-prompt';
    let shell = null;
    let repBefore = 0;
    if (prompt) {
        for (let i = 0; i < 40 && !vm.serial().includes('device registered'); i++) await sleep(500);
        await sleep(3000);
        repBefore = vm.inputScancodes();
        await vm.type('root');
        await vm.key('ret');
        const pw = await waitFor('Password:', 40000);
        if (pw) {
            await vm.type('root');
            await vm.key('ret');
        }
        shell = await waitFor('root@formaos', 40000);
        stage = shell ? 'shell' : (pw ? 'after-password' : 'after-user');
    }
    const s = vm.serial();
    const repAfter = vm.inputScancodes();
    fs.writeFileSync(
        path.join(__dirname, `_xtr_${idx}.log`),
        `stage=${stage} shell=${shell} secs=${Math.round((Date.now() - t0) / 1000)} scanBefore=${repBefore} scanAfter=${repAfter}\n${s}`,
    );
    let tsz = 0;
    try { tsz = fs.statSync(traceFile).size; } catch {}
    console.log(`xtr${idx} smp=${smp} stage=${stage} scan ${repBefore}->${repAfter} trace=${tsz}B`);
    try { await vm.stop(); } catch {}
    process.exit(0);
})();
