// 临时探针：裸启动一次，采串口（用于抓启动期偶发崩溃/写断点取证）。
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '.', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');

const { Vm, sleep } = require('./testlib');

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const secs = Number(process.env.FORMA_WAIT_SECS || 25);
    const smp = Number(process.env.FORMA_PROBE_SMP || 4);
    const vm = new Vm({ smp, authenticate: false });
    vm.start().catch(() => {});
    await sleep(secs * 1000);
    const s = vm.serial();
    // 落盘到仓库根的 boot 日志（路径跟随仓库，不写死盘符）。
    fs.writeFileSync(path.join(__dirname, '..', '..', `_boot${idx}.log`), s);
    const tags = [];
    for (const k of ['[WP] BAD', '[IRET] BAD', 'KERNEL EXCEPTION', 'KERNEL PANIC', 'selftest ok', 'FormaOS login:']) {
        const n = s.split(k).length - 1;
        if (n) tags.push(`${k}x${n}`);
    }
    console.log(`boot${idx}: len=${s.length} ${tags.join(' ')}`);
    try { await vm.stop(); } catch {}
    process.exit(0);
})();
