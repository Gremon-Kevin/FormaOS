// 记录/重放（QEMU rr）探针。
//
//   FORMA_RR=record FORMA_QEMU_SMP=4 node boot/test/_rr.js
//     → 在 rrfile 里录一次"跑到崩溃为止"的开机
//   FORMA_RR=replay node boot/test/_rr.js
//     → 同一份 rrfile 重放，崩溃应当每次都在同一处出现
//
// 串口里出现 KERNEL EXCEPTION / [IRET] BAD 即判定"复现"，停止并落盘日志。
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');

(async () => {
    const mode = process.env.FORMA_RR || 'record';
    const smp = Number(process.env.FORMA_QEMU_SMP || 4);
    const waitMs = Number(process.env.FORMA_RR_WAIT || 60000);
    const tag = process.env.FORMA_RR_TAG || 'rr';
    const vm = new Vm({ smp, authenticate: false });
    let startErr = null;
    vm.start().catch((e) => { startErr = e; });
    let hit = '';
    const deadline = Date.now() + waitMs;
    while (Date.now() < deadline) {
        await sleep(500);
        const s = vm.serial();
        if (s.includes('KERNEL EXCEPTION')) { hit = 'KERNEL EXCEPTION'; break; }
        if (s.includes('[IRET] BAD')) { hit = '[IRET] BAD'; break; }
        if (s.includes('FormaOS login:')) { hit = 'login'; }
    }
    const s = vm.serial();
    fs.writeFileSync(
        path.join(__dirname, `_rr_${tag}_${mode}.log`),
        `mode=${mode} smp=${smp} hit=${hit || 'none'}\n${s}`,
    );
    console.log(`rr ${mode}: smp=${smp} hit=${hit || 'none'} len=${s.length}`);
    try { await vm.stop(); } catch {}
    process.exit(0);
})();
