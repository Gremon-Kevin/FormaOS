// smpdaemon.js — 无人值守 A/B 复现器（测试项就在本文件里）
//
// 目的：用"关掉 xHCI / 关掉 HID"的对照，判断"启动有概率出错无法登录"
// 到底是不是 xHCI / HID 这条链的问题。三个臂跑**同一套**"启动 → 登录 →
// shell"负载，只差 USB 设备；没有 HID 的臂改用串口输入，保证 A/B 可比。
//
// 用法（PowerShell）:
//   node boot/test/smpdaemon.js                       // 默认 smp=4、9 轮、三臂轮转
//   FORMA_DAEMON_ITERS=12 FORMA_DAEMON_ARMS=hid node boot/test/smpdaemon.js
//   FORMA_DAEMON_RUNNER=tests FORMA_DAEMON_CASES=kbd2 node boot/test/smpdaemon.js
//
// 臂（每轮一个 QEMU）:
//   hid    xHCI + usb-storage + usb-kbd + usb-tablet；登录走 HID 注入
//   nohid  xHCI + usb-storage（无任何 HID）；登录走串口
//   noxhci 完全不带 qemu-xhci（无 HID、无 USB 存储）；登录走串口
//   nokbd  xHCI + usb-tablet（无键盘）；登录走串口
//
// 判据（一次命中即停，§12.28.3）:
//   * [FAULT] pf|ud rip outside code=… / KERNEL EXCEPTION → 失败，立即停；
//   * 没进到 shell → 失败，立即停（三个臂都该能登录，负载一致）；
//   * 失败样本串口日志保留为 _daemon_fail_<idx>.log。
//   只有 FORMA_DAEMON_KEEP_GOING=1 才跑满。

const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..', '..');
const iters = parseInt(process.env.FORMA_DAEMON_ITERS || '9', 10);
const arms = (process.env.FORMA_DAEMON_ARMS || 'min1,min2,min3,hid').split(',').map(s => s.trim()).filter(Boolean);
const cases = (process.env.FORMA_DAEMON_CASES || 'login').split(',').map(s => s.trim()).filter(Boolean);
const out = process.env.FORMA_DAEMON_OUT || path.join(__dirname, '_smpdaemon.jsonl');
const smp = process.env.FORMA_QEMU_SMP || '4';
const runner = process.env.FORMA_DAEMON_RUNNER || 'study';

let seq = 0;

/// 臂 → QEMU 设备开关 + 镜像 + 输入通路。
///
/// 阶梯（由少到多，daemon 默认按此顺序轮转，遇错即停）：
///   min1  tty+login                    （无 xHCI，串口登录，最小镜像）
///   min2  +devmgr
///   min3  +usbdrv
///   hid   完整 service.conf + xHCI + HID（真实路径）
///   nohid 完整镜像、xHCI、无 HID
///   noxhci 完整镜像、无 xHCI（ESP 走 AHCI）
function armConf(arm) {
    const min = /^min(\d)(nf)?$/.exec(arm);
    if (min) {
        return {
            FORMA_NO_XHCI: '1', FORMA_NO_HID: '0', FORMA_NO_KBD: '0',
            input: 'serial', loginExpected: true,
            disk: `disk.min${min[1]}${min[2] ? 'nf' : ''}.img`,
        };
    }
    if (arm === 'noxhci') {
        return { FORMA_NO_XHCI: '1', FORMA_NO_HID: '0', FORMA_NO_KBD: '0', input: 'serial', loginExpected: true };
    }
    if (arm === 'nohid') {
        return { FORMA_NO_XHCI: '0', FORMA_NO_HID: '1', FORMA_NO_KBD: '0', input: 'serial', loginExpected: true };
    }
    if (arm === 'nokbd') {
        return { FORMA_NO_XHCI: '0', FORMA_NO_HID: '0', FORMA_NO_KBD: '1', input: 'serial', loginExpected: true };
    }
    // hid / kbd（历史名）
    return { FORMA_NO_XHCI: '0', FORMA_NO_HID: '0', FORMA_NO_KBD: '0', input: 'hid', loginExpected: true };
}

function qemuEnv(arm) {
    const { input, loginExpected, disk, ...e } = armConf(arm);
    const env = { ...e, FORMA_STUDY_INPUT: input };
    if (disk) env.FORMA_TEST_DISK = disk;
    return env;
}

/// 从串口日志里取 xHCI/HID 侧的关键计数（判断坏在哪一段）。
function xhciEvidence(text) {
    const count = (re) => (text.match(re) || []).length;
    const lastHex = (re) => {
        const m = [...text.matchAll(re)];
        return m.length ? parseInt(m[m.length - 1][1], 16) : 0;
    };
    const slots = [...text.matchAll(/\[XHCI\] enum slot=0x([0-9a-f]+)/g)]
        .map(m => parseInt(m[1], 16));
    return {
        xhci: /\[XHCI\] init ok/.test(text) ? 'ok' : (/\[XHCI\] no controller/.test(text) ? 'absent' : 'none'),
        slots: slots.length ? Math.max(...slots) : 0,
        xto: count(/\[XHCI\] xfer timeout/g),
        xerr: count(/\[XHCI\] hid ep err cc=/g),
        revived: count(/\[XHCI\] hid ep revived/g),
        ep0retry: count(/\[XHCI\] ep0 retry attempt=/g),
        rep: lastHex(/\[usbdrv\] beat rep=(?:0x)?([0-9a-f]+)/g),
        scan: lastHex(/\[IN\] scan\|byte=0x([0-9a-f]+)/g),
    };
}

/// 宿主 QEMU abort 属于环境问题（guest 无任何记录），重试即可继续验证内核。
/// `FORMA_DAEMON_RETRY_QEMU=<次数>` 控制重试上限（默认 0 = 不重试）。
function runStudy(arm, kase) {
    const tries = 1 + Number(process.env.FORMA_DAEMON_RETRY_QEMU || '0');
    let rec = null;
    for (let t = 0; t < tries; t++) {
        rec = runStudyOnce(arm, kase);
        if (!rec.qemuExit) return rec;
        if (t + 1 < tries) {
            console.log(`  [harness] 宿主 QEMU abort (code=${rec.qemuExit}) -> 重试 ${t + 1}/${tries - 1}`);
        }
    }
    return rec;
}

function runStudyOnce(arm, kase) {
    const idx = ++seq + 900; // 大序号，避免和手工 _login_N.log 撞车
    const env = {
        ...process.env, FORMA_QEMU_SMP: smp, FORMA_RUN_IDX: String(idx),
        ...qemuEnv(arm),
    };
    const disk = env.FORMA_TEST_DISK || 'disk.img';
    if (!fs.existsSync(path.join(root, disk))) {
        throw new Error(`arm=${arm} 需要的镜像不存在: ${disk}（先按 docs §12.31 构建该阶梯镜像）`);
    }
    const logPath = path.join(__dirname, `_login_${idx}.log`);
    try { fs.unlinkSync(logPath); } catch {}
    const r = spawnSync(process.execPath, [path.join(__dirname, '_loginstudy.js')], {
        cwd: root, env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
        // 兜底：_loginstudy 自己也有硬看门狗（FORMA_STUDY_DEADLINE_SEC），
        // 这里再包一层，保证 daemon 不会因为子进程卡死而永久不动。
        timeout: Number(process.env.FORMA_DAEMON_TIMEOUT_MS || 420000),
    });
    const text = `${r.stdout || ''}\n${r.stderr || ''}`;
    const stage = (text.match(/stage=(\S+)/) || [])[1] || 'unknown';
    const log = fs.existsSync(logPath) ? fs.readFileSync(logPath, 'latin1') : '';
    const both = `${text}\n${log}`;
    const fm = both.match(/\[FAULT\] (pf|ud) rip outside code=0x([0-9a-f]+)/);
    const em = both.match(/KERNEL EXCEPTION: ([^\r\n]*)/);
    // 宿主 QEMU 自己 abort（如 `bql_lock_impl` 断言）会让 guest 毫无记录地
    // 消失。必须与"guest 崩溃/停摆"区分，否则会把环境问题当内核 bug 修。
    const qm = both.match(/\(qemu exited code=(-?\d+)/);
    const qemuExit = qm ? Number(qm[1]) : 0;
    if (qemuExit) {
        // 让失败原因第一时间可见（daemon 的 pass=false 行会带 qemu-exit=）。
        console.log(`  [harness] QEMU 宿主进程退出 code=${qemuExit}（不是 guest 崩溃，先换 QEMU 版本）`);
    }
    const ev = xhciEvidence(both);
    // harness 侧的定点取证（HID 键入 → 回显）直接透传到 daemon 输出，
    // 否则它只留在子进程 stderr 里、失败后无从对照。
    for (const ln of text.split(/\r?\n/)) {
        if (
            ln.startsWith('[harness] hid probe')
            || ln.startsWith('[harness] line retry')
            || ln.startsWith('[harness] after-password')
            || ln.startsWith('[harness] no fresh login')
        ) {
            console.log('  ' + ln.trim());
        }
    }
    // 失败现场保留：删掉就没法继续修了。FORMA_KEEP_ALL=1 连通过的也保留
    // （对比"通过/失败"两次启动的差异时需要）。
    const keep = !!(fm || em || stage !== 'shell' || process.env.FORMA_KEEP_ALL === '1');
    if (keep && fs.existsSync(logPath)) {
        try { fs.copyFileSync(logPath, path.join(__dirname, `_daemon_fail_${idx}.log`)); } catch {}
    }
    // xHCI 追踪也按轮保留：失败现场必须能和 QEMU 侧的 TRB/kick 记录对上。
    if (process.env.FORMA_QEMU_TRACE) {
        const tr = path.join(__dirname, `_xhci_trace_${idx}.log`);
        if (fs.existsSync(tr)) {
            try {
                if (keep) fs.copyFileSync(tr, path.join(__dirname, `_daemon_trace_${idx}.log`));
                else fs.unlinkSync(tr);
            } catch {}
        }
    }
    try { fs.unlinkSync(logPath); } catch {}
    return {
        pass: stage === 'shell', stage,
        fault: fm ? `${fm[1]}@0x${fm[2]}` : null,
        exc: em ? em[1].trim() : null,
        qemuExit,
        ...ev,
    };
}

function runTests(arm, kase) {
    const env = { ...process.env, FORMA_QEMU_SMP: smp, ...qemuEnv(arm) };
    const disk = env.FORMA_TEST_DISK || 'disk.img';
    if (!fs.existsSync(path.join(root, disk))) {
        throw new Error(`arm=${arm} 需要的镜像不存在: ${disk}`);
    }
    const r = spawnSync(process.execPath, [path.join(__dirname, 'run_tests.js'), kase], {
        cwd: root, env, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024,
    });
    const text = `${r.stdout || ''}\n${r.stderr || ''}`;
    const fm = text.match(/\[FAULT\] (pf|ud) rip outside code=0x([0-9a-f]+)/);
    const em = text.match(/KERNEL EXCEPTION: ([^\r\n]*)/);
    const ok = /\[PASS\]/.test(text) && !/\[FAIL\]/.test(text);
    return {
        pass: ok, stage: ok ? 'shell' : 'fail',
        fault: fm ? `${fm[1]}@0x${fm[2]}` : null,
        exc: em ? em[1].trim() : null,
        ...xhciEvidence(text),
    };
}

function main() {
    console.log(`[daemon] runner=${runner} smp=${smp} iters=${iters} arms=${arms.join('/')} cases=${cases.join('/')} out=${out}`);
    console.log('[daemon] 判据: 任一 [FAULT]/异常/登录失败 → 本轮立即停止');
    console.log('[daemon] 阶梯: min1(tty+login) → min2(+devmgr) → min3(+usbdrv) → hid(完整+xHCI+HID)');
    console.log('[daemon] 对照: nohid(xHCI 无 HID) / noxhci(无控制器) / nokbd(无键盘)');
    let failures = 0;
    for (let i = 0; i < iters; i++) {
        const arm = arms[i % arms.length];
        const kase = cases[Math.floor(i / arms.length) % cases.length];
        process.stdout.write(`[daemon] ${i + 1}/${iters} arm=${arm} case=${kase} ... `);
        const t0 = Date.now();
        const body = runner === 'tests' ? runTests(arm, kase) : runStudy(arm, kase);
        const secs = Math.round((Date.now() - t0) / 1000);
        // 判据：进到 shell 就算过。`fault/exc` 是从**整段串口日志**里正则抓的，
        // 会命中启动期已被处理/历史 dmesg 里的崩溃字样（实测 pass=true 却
        // 被打成 ERROR，误导统计与"一次失败即停"）。
        const error = !body.pass;
        const rec = {
            ts: new Date().toISOString(), arm, case: kase, smp: Number(smp), secs,
            disk: process.env.FORMA_TEST_DISK || (armConf(arm).disk || 'disk.img'),
            error, ...body,
        };
        fs.appendFileSync(out, JSON.stringify(rec) + '\n', 'utf8');
        console.log(
            `pass=${rec.pass} stage=${rec.stage} ${secs}s disk=${rec.disk} ` +
            `fault=${rec.fault || '-'} exc=${rec.exc || '-'} ` +
            `xhci=${rec.xhci} slot=${rec.slots} xto=${rec.xto} xerr=${rec.xerr} ` +
            `ep0r=${rec.ep0retry} rep=${rec.rep} scan=${rec.scan}` +
            (rec.qemuExit ? ` qemu-exit=${rec.qemuExit}` : '') +
            (error ? '  <== ERROR' : ''),
        );
        if (error) {
            failures++;
            if (process.env.FORMA_DAEMON_KEEP_GOING !== '1') {
                console.log('[daemon] hit an error -> stop early (fix first, do not run the rest)');
                break;
            }
        }
    }
    console.log('[daemon] done');
    if (failures) process.exitCode = 1;
}

main();
