// 登录链路复现探针：boot → 等 login 提示 → 发 root → 等 shell 提示符。
// 失败时把串口尾部落到 _login_<idx>.log，便于定位卡在哪一步。
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');
const sym = require('./sym');

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const smp = Number(process.env.FORMA_QEMU_SMP || 2);
    const vm = new Vm({ smp, authenticate: false });
    await vm.start();
    const waitFor = async (needle, ms) => {
        const end = Date.now() + ms;
        while (Date.now() < end) {
            const s = vm.serial();
            if (s.includes(needle)) return 'serial';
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
        // 与 testlib 的 authenticate 一致：等 HID 注册 + 3s 稳定期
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
    let extra = '';
    if (stage !== 'shell') {
        // 冻结现场取证：从 QEMU 外部读每个 vCPU 的 RIP/CR3/HLT（内核里的 AP
        // 也常常睡在 idle，不能指望它当见证者）。
        try {
            const regs = await vm.registers();
            await sleep(1000);
            const regs2 = await vm.registers();
            const base = sym.loadBase(vm.serial());
            regs.forEach((r, i) => {
                const rip = (r.match(/RIP=([0-9a-f]+)/i) || [])[1] || '?';
                const rip2 = ((regs2[i] || '').match(/RIP=([0-9a-f]+)/i) || [])[1] || '?';
                const cr3 = (r.match(/CR3=([0-9a-f]+)/i) || [])[1] || '?';
                const hlt = /HLT=1/i.test(r) ? ' HLT' : '';
                const stuck = rip === rip2 ? ' SAME' : '';
                let symName = '';
                if (rip !== '?' && base != null) {
                    const n = sym.resolveRuntime(parseInt(rip, 16), base);
                    if (n) symName = ` ${n}`;
                }
                console.log(`  cpu${i} rip=0x${rip}${symName}${hlt}${stuck} (1s later 0x${rip2}) cr3=0x${cr3}`);
            });
            extra = '\n' + regs.map((r, i) => `--- cpu${i} ---\n${r}`).join('\n');
        } catch (e) {
            console.log(`  registers() failed: ${e.message}`);
        }
    }
    fs.writeFileSync(
        path.join(__dirname, `_login_${idx}.log`),
        `stage=${stage} shell=${shell} secs=${Math.round((Date.now() - t0) / 1000)}\n${s}${extra}`,
    );
    console.log(`login${idx} smp=${smp} stage=${stage} shell=${!!shell} t=${Math.round((Date.now() - t0) / 1000)}s len=${s.length}`);
    try { await vm.stop(); } catch {}
    process.exit(0);
})();
