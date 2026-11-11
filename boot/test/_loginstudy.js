// 登录链路复现探针：boot → 等 login 提示 → 发 root → 等 shell 提示符。
// 失败时把串口尾部落到 _login_<idx>.log，便于定位卡在哪一步。
const fs = require('fs');
const path = require('path');
const { Vm, sleep } = require('./testlib');
const sym = require('./sym');

// 硬看门狗：任何 await（QMP / 串口 socket / pmemsave）卡死时，daemon 的
// spawnSync 会无限期挂住（实测一次挂 17 分钟、无任何输出）。到点必须留下
// 现场并退出，让上层按"失败"处理、继续下一轮修复。
// 用 unref：正常路径结束时不会拖住进程。
let vmRef = null;
const HARD_SEC = Number(process.env.FORMA_STUDY_DEADLINE_SEC || 300);
const hardTimer = setTimeout(() => {
    const idx0 = process.env.FORMA_RUN_IDX || '0';
    let s = '';
    try { s = vmRef ? vmRef.serial() : ''; } catch {}
    try {
        fs.writeFileSync(
            path.join(__dirname, `_login_${idx0}.log`),
            `stage=timeout shell=false secs=${HARD_SEC}\n${s}`,
        );
    } catch {}
    console.log(`login${idx0} smp=${process.env.FORMA_QEMU_SMP || 2} stage=timeout shell=false t=${HARD_SEC}s len=${s.length}`);
    try { if (vmRef && vmRef.proc) vmRef.proc.kill('SIGKILL'); } catch {}
    process.exit(3);
}, HARD_SEC * 1000);
if (hardTimer.unref) hardTimer.unref();

(async () => {
    const idx = process.env.FORMA_RUN_IDX || '0';
    const smp = Number(process.env.FORMA_QEMU_SMP || 2);
    // 输入通路：hid（默认，QEMU send-key → xHCI → usbdrv）或 serial（tty 的
    // 串口 stdin）。没有 xHCI/HID 的对照组必须用 serial，才能跑同一套
    // "登录 → shell" 负载（否则 nohid 组永远停在提示符，A/B 不可比）。
    // `serialMode` 在 HID 交付失败后**会话级**切到串口：tty 把 stdin 当
    // 一等输入源，两条路径语义等价（同一行规程）。
    let serialMode = process.env.FORMA_STUDY_INPUT === 'serial';
    const input = serialMode ? 'serial' : 'hid';
    const vm = new Vm({ smp, authenticate: false });
    vmRef = vm;
    await vm.start();
    const waitFor = async (needle, ms) => {
        const end = Date.now() + ms;
        while (Date.now() < end) {
            // QEMU 宿主进程已退出（如 bql 断言 abort）：立刻放弃，别空等
            // 90s（否则一次环境故障要浪费一分半，重试策略也没法用）。
            if (vm.exited()) return null;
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
        if (serialMode) {
            vm.serialSock.write(text + '\n');
            await sleep(300);
        } else {
            await vm.type(text);
            await vm.key('ret');
        }
    };
    const t0 = Date.now();
    const countOcc = (s, needle) => s.split(needle).length - 1;
    // 等到**新的一次** `FormaOS login:` 出现（login 被 sysmgr 重启后）。
    // 现场（0005 §12.47）：重试只等 200ms 就再打一行，而 login 重启要几秒，
    // 于是第二轮的 `root` 被当成新一轮的**用户名**、密码又落到用户名上，
    // 结果必定 `Login incorrect` —— 纯属 harness 与 login 重启错位。
    const waitFreshLogin = async (ms) => {
        const base = countOcc(vm.serial(), 'FormaOS login:');
        const end = Date.now() + ms;
        while (Date.now() < end) {
            if (vm.exited()) return false;
            if (countOcc(vm.serial(), 'FormaOS login:') > base) return true;
            await sleep(100);
        }
        return false;
    };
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
        //
        // HID 注入另有一个**宿主侧**失败模式（0005 §12.54）：QMP send-key
        // 回执正常、guest 端点也已武装，但 QEMU 整轮一次按键完成事件都不投
        // （trace 里只有 2 次 xfer_start）。这个在 guest 里无解，而 tty 的
        // stdin 本来就是同权输入源——所以第一次 HID 失败后直接切串口重试，
        // 且**不需要**等新的 login 提示符（没人真的把用户名送进去，login
        // 不会重启）。
        let pw = null;
        for (let attempt = 0; attempt < 4 && !pw; attempt++) {
            if (attempt > 0) {
                // 清行：两条源都发 Ctrl-U（同一行规程，幂等）。
                if (serialMode) {
                    vm.serialSock.write('\x15');
                } else {
                    vm.serialSock.write('\x15'); // HID 没投递时靠它清残行
                    await vm.key('ctrl+u');
                }
                await sleep(200);
                if (!serialMode) {
                    process.stderr.write('[harness] hid input silent; retry via serial\n');
                    serialMode = true;
                } else if (!(await waitFreshLogin(20000))) {
                    process.stderr.write('[harness] no fresh login prompt after restart; stop retry\n');
                    break;
                }
            }
            // 定点取证（0005 §12.47）：记录"键入前"的串口长度与 HID 链路
            // 计数器，等不到 Password 时把两侧数字一起打出来 —— 才能区分
            // "harness 的键没进 QEMU" / "进了 QEMU 但设备没投包" /
            // "投了但我们没消费"。
            const before = vm.serial().length;
            await submitLine('root');
            pw = await waitFor('Password:', serialMode ? 15000 : 40000);
            if (!pw && !serialMode) {
                const s = vm.serial();
                const tail = s.slice(before);
                const echoes = (tail.match(/root/g) || []).length;
                const beats = tail.match(/\[usbdrv\] beat rep=(\d+)/g) || [];
                const lastBeat = beats.length ? beats[beats.length - 1] : '(none)';
                const hidDiag = /\[XH\] slotep=/.test(s) ? 'present' : 'absent';
                const xrDiag = /\[XR\] deq=/.test(s) ? 'present' : 'absent';
                process.stderr.write(
                    `[harness] hid probe attempt=${attempt} echoed=${echoes} ${lastBeat} ` +
                    `xh_diag=${hidDiag} xr_diag=${xrDiag} typed_bytes=${tail.length} ` +
                    `keyerr=${vm.keyErrors || 0}\n`,
                );
                // 串口尾部（含内核侧各计数）随失败日志一起保存。
                process.stderr.write('[harness] serial tail:\n' + tail.slice(-1200) + '\n');
            }
        }
        if (pw) {
            for (let attempt = 0; attempt < 4 && !shell; attempt++) {
                if (attempt > 0) {
                    // 密码之后的 shell 提示符丢失时，login 可能已经重启：
                    // 等新一轮提示符再打，否则把命令打进用户名。 
                    if (!(await waitFreshLogin(20000))) break;
                }
                await submitLine('root');
                shell = await waitFor('root@formaos', 20000);
            }
            if (!shell) {
                // 定点取证：区分"认证失败(Login incorrect)"与"认证通过但
                // shell 立即退出(login exited code=0 → sysmgr 重启 login)"。
                const s = vm.serial();
                const ex = s.match(/\[sysmgr\] login exited code=\s*(\d+)/g) || [];
                const inc = (s.match(/Login incorrect/g) || []).length;
                const font = (s.match(/\[font\] open failed/g) || []).length;
                process.stderr.write(
                    `[harness] after-password: login_exit=${ex.slice(-3).join('|') || '(none)'} ` +
                    `incorrect=${inc} font_fail=${font}\n`,
                );
            }
        }
        stage = shell ? 'shell' : (pw ? 'after-password' : 'after-user');
    }
    const s = vm.serial();
    let extra = '';
    if (stage !== 'shell') {
        // QEMU 是否已退出：guest triple fault 会让串口**戛然而止**且不再有任何
        // 输出，取证时必须区分"僵死"与"已死"。
        extra += vm.exited()
            ? `\n(qemu exited code=${vm.proc.exitCode} signal=${vm.proc.signalCode})\nstderr: ${(vm.stderr || '').slice(-1200)}`
            : '\n(qemu alive at capture)';
        // QEMU 事件日志尾部：triple fault 的最后一条异常在这里。
        if (vm.debugLog) {
            try {
                const dbg = fs.readFileSync(vm.debugLog, 'utf8');
                extra += '\n(qemu debug tail, ' + dbg.length + ' bytes)\n' + dbg.slice(-6000);
            } catch {}
        }
        // 停摆看门狗在被杀之前抓过一次寄存器；那是**唯一**可信的现场
        // （QEMU 已被 kill 时，下面这次 registers() 只会返回空串）。
        if (vm.stallRegs && vm.stallRegs.length) {
            extra += '\n(stall capture before kill)\n' +
                vm.stallRegs.map((r, i) => `--- stall cpu${i} ---\n${r || '(empty)'}`).join('\n');
        }
        // 冻结现场取证：从 QEMU 外部读每个 vCPU 的 RIP/CR3/HLT（内核里的 AP
        // 也常常睡在 idle，不能指望它当见证者）。
        // QEMU 已退出时不要抓（每个 qmp 要等 8s 超时，纯浪费）。
        if (!vm.exited()) try {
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
            extra += '\n' + regs.map((r, i) => `--- cpu${i} ---\n${r}`).join('\n') + '\n' + stackNotes.join('\n');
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
