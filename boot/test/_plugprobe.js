// 用 TCG 插件记录"落进内核栈区间的写"，抓内存破坏的写入者。
//
// 与其它探针不同：这里的证据来自 QEMU 的翻译执行层，能看到**每一条写**的
// {写入指令 PC, 目标 VA, 写入值} —— 不依赖内核自己的探针，也不需要事先
// 知道受害者地址（只给一个区间）。
//
// 用法：FORMA_RUN_IDX=n [FORMA_PLUGIN_ARGS=...] node boot/test/_plugprobe.js
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const smp = Number(process.env.FORMA_QEMU_SMP || 4);
    const outFile = path.join(__dirname, `_plug_${idx}.txt`).replace(/\\/g, '/');
    try { fs.unlinkSync(outFile); } catch {}
    const dll = path.join(__dirname, 'plugin', 'logwrites.dll').replace(/\\/g, '/');
    const args = process.env.FORMA_PLUGIN_ARGS
        || `lo=0xffff800000200000,hi=0xffff800000600000,kptr=1,max=8192,out=${outFile}`;
    const extra = ['-accel', 'tcg', '-plugin', `${dll},${args}`];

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
        path.join(__dirname, `_plug_${idx}.log`),
        `stage=${stage} shell=${shell} secs=${Math.round((Date.now() - t0) / 1000)}\n${s}`,
    );
    console.log(`plug${idx} smp=${smp} stage=${stage}`);
    try { await vm.stop(); } catch {}
    await sleep(800);
    let n = 0;
    try { n = fs.readFileSync(outFile, 'utf8').split(/\r?\n/).length; } catch {}
    console.log(`  plugin-lines=${n}`);
    process.exit(0);
})();
