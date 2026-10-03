// exFAT E2E:mkfs exfat → mount → 写读回环 → eject → 重挂持久化。
const { Vm, sleep } = require('../testlib');

(async () => {
    const vm = new Vm();
    await vm.start();
    const before = await vm.vga();
    const run = async (cmd, tries = 3) => {
        for (let t = 0; t < tries; t++) {
            try {
                await vm.line(cmd); // QMP 打字偶发丢键(已知 bug):超时重发
                await sleep(1500);
                return (await vm.vga()).text || '';
            } catch { console.log(`  retry ${cmd}`); }
        }
        return (await vm.vga()).text || '';
    };
    const _ = before;
    // 主验证:exfattest 一揽子(mkfs exfat/mount/mkdir/12KB 扩链读写/
    // rename/unlink/重挂持久化/项探测)——短命令规避 QMP 打字丢键
    let s = await run('exfattest disk1', 4);
    const lines = s.split('\n').filter(l => /PASS|FAIL|ALL PASS/.test(l));
    console.log(lines.join('\n') || s.slice(-300));
    try { await vm.stop(); } catch {}
})().catch(e => { console.error('FATAL:', e.message); process.exit(1); });
