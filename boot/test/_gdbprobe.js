// QEMU 外部取证：`-d int,guest_errors` + gdbstub(`-s`)。
//
// 内核自己的崩溃转储只能看到"崩的那一刻"；这里要的是 QEMU 视角的**全局**：
// 崩溃之前有没有被处理掉的异常（#GP/#PF）、有没有 CPU reset、有没有
// guest 级错误。这些在内核日志里是看不到的。
//
// 用法：FORMA_RUN_IDX=n node boot/test/_gdbprobe.js
// 产物：_gdb_<idx>.log（串口）、_gdb_<idx>.qlog（QEMU -d 日志）
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const smp = Number(process.env.FORMA_QEMU_SMP || 4);
    const qlog = path.join(__dirname, `_gdb_${idx}.qlog`).replace(/\\/g, '/');
    try { fs.unlinkSync(qlog); } catch {}
    const extra = [
        '-d', 'int,guest_errors',
        '-D', qlog,
        // gdbstub：需要时 `target remote :1234`（端口固定，单实例运行）。
        '-s',
    ];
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
    if (prompt) {
        for (let i = 0; i < 40 && !vm.serial().includes('device registered'); i++) await sleep(500);
        await sleep(3000);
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
    fs.writeFileSync(
        path.join(__dirname, `_gdb_${idx}.log`),
        `stage=${stage} shell=${shell} secs=${Math.round((Date.now() - t0) / 1000)}\n${s}`,
    );
    let qsz = 0;
    try { qsz = fs.statSync(qlog).size; } catch {}
    console.log(`gdb${idx} smp=${smp} stage=${stage} qlog=${qsz}B`);
    try { await vm.stop(); } catch {}
    process.exit(0);
})();
