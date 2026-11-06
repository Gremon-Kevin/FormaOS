// 临时探针：裸启动一次，采串口（用于抓启动期偶发崩溃/写断点取证）。
const fs = require('fs');
const { Vm, sleep } = require('./testlib');

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const secs = Number(process.env.FORMA_WAIT_SECS || 25);
    const smp = Number(process.env.FORMA_PROBE_SMP || 4);
    const vm = new Vm({ smp, authenticate: false });
    vm.start().catch(() => {});
    await sleep(secs * 1000);
    const s = vm.serial();
    fs.writeFileSync('D:/formasrc/_boot' + idx + '.log', s);
    const tags = [];
    for (const k of ['[WP] BAD', '[IRET] BAD', 'KERNEL EXCEPTION', 'KERNEL PANIC', 'selftest ok', 'FormaOS login:']) {
        const n = s.split(k).length - 1;
        if (n) tags.push(`${k}x${n}`);
    }
    console.log(`boot${idx}: len=${s.length} ${tags.join(' ')}`);
    try { await vm.stop(); } catch {}
    process.exit(0);
})();
