// 登录链路复现探针：boot → 等 login 提示 → 发 root → 等 shell 提示符。
// 失败时把串口尾部落到 _login_<idx>.log，便于定位卡在哪一步。
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');
const sym = require('./sym');

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const smp = Number(process.env.FORMA_QEMU_SMP || 2);
    // 输入通路：hid（默认，QEMU send-key → xHCI → usbdrv）或 serial（tty 的
    // 串口 stdin）。没有 xHCI/HID 的对照组必须用 serial，才能跑同一套
    // "登录 → shell" 负载（否则 nohid 组永远停在提示符，A/B 不可比）。
    const input = process.env.FORMA_STUDY_INPUT === 'serial' ? 'serial' : 'hid';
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
    // 登录一行：HID 走 send-key，串口直接写（tty 的行规程两条入口等价）。
    const submitLine = async (text) => {
        if (input === 'serial') {
            vm.serialSock.write(text + '\n');
            await sleep(300);
        } else {
            await vm.type(text);
            await vm.key('ret');
        }
    };
    const t0 = Date.now();
    const prompt = await waitFor('FormaOS login:', 90000);
    let stage = prompt ? 'prompt' : 'no-prompt';
    let shell = null;
    if (prompt) {
        if (input === 'serial') {
            // 串口输入不依赖 HID 注册；只等服务链把 login 的 stdin 接好。
            await sleep(1500);
        } else {
            // 与 testlib 的 authenticate 一致：等 HID 注册 + 3s 稳定期
            for (let i = 0; i < 40 && !vm.serial().includes('device registered'); i++) await sleep(500);
            await sleep(3000);
        }
        // 登录：串口/TTY 的输入通路有启动窗口（tty 主循环尚未接通时写进去
        // 的整行会丢），单次发送会偶发"提示符在、输入没到"的假失败。
        // 与 testlib 一致做重试（先 Ctrl-U 清残行），最多 4 次。
        let pw = null;
        for (let attempt = 0; attempt < 4 && !pw; attempt++) {
            if (attempt > 0) {
                if (input === 'serial') vm.serialSock.write('\x15');
                else await vm.key('ctrl+u');
                await sleep(200);
            }
            await submitLine('root');
            pw = await waitFor('Password:', input === 'serial' ? 15000 : 40000);
        }
        if (pw) {
            for (let attempt = 0; attempt < 4 && !shell; attempt++) {
                await submitLine('root');
                shell = await waitFor('root@formaos', 20000);
            }
        }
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
            const stackNotes = [];
            for (let i = 0; i < regs.length; i++) {
                const r = regs[i] || '';
                const rip = (r.match(/RIP=([0-9a-f]+)/i) || [])[1] || '?';
                const rip2 = ((regs2[i] || '').match(/RIP=([0-9a-f]+)/i) || [])[1] || '?';
                const rsp = (r.match(/RSP=([0-9a-f]+)/i) || [])[1] || '?';
                const cr3 = (r.match(/CR3=([0-9a-f]+)/i) || [])[1] || '?';
                const hlt = /HLT=1/i.test(r) ? ' HLT' : '';
                const stuck = rip === rip2 ? ' SAME' : '';
                let symName = '';
                if (rip !== '?' && base != null) {
                    const n = sym.resolveRuntime(parseInt(rip, 16), base);
                    if (n) symName = ` ${n}`;
                }
                console.log(`  cpu${i} rip=0x${rip}${symName}${hlt}${stuck} rsp=0x${rsp} cr3=0x${cr3}`);
                // 栈回溯（穷人版）：内核栈在 phys_win 别名区，物理地址 = RSP -
                // 0xffff800000000000，数值 < 2^32，可安全用 QMP pmemsave 抓。
                // 把栈上的 8 字节字逐个做符号化：能解析成内核符号的就是返回
                // 地址，能直接看到"谁 return 到了 0x8019 这种野地址"。
                if (base != null && rsp !== '?') {
                    const PHYS = 0xffff800000000000n;
                    const rspN = BigInt('0x' + rsp);
                    if (rspN >= PHYS && rspN - PHYS < 0x40000000n) {
                        const phys = Number(rspN - PHYS);
                        try {
                            const buf = await vm.pmem(phys - 0x80, 0x300);
                            const hits = [];
                            for (let k = 0; k + 8 <= buf.length; k += 8) {
                                const w = buf.readBigUInt64LE(k);
                                if (w < 0x08000000n || w >= 0x20000000n) continue;
                                const n = sym.resolveRuntime(Number(w), base);
                                if (n) hits.push(`+0x${k.toString(16)}:0x${w.toString(16)}=${n}`);
                            }
                            stackNotes.push(`  cpu${i} stack: ${hits.slice(0, 12).join(' ') || '-'}`);
                            console.log(stackNotes[stackNotes.length - 1]);
                        } catch (e) {
                            stackNotes.push(`  cpu${i} stack: pmem failed ${e.message}`);
                        }
                    }
                }
            }
            extra = '\n' + regs.map((r, i) => `--- cpu${i} ---\n${r}`).join('\n') + '\n' + stackNotes.join('\n');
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
