// smpdaemon.js — 长时间无人值守采样器（回答"是不是键盘/某开关的问题"这类需要 n≥10 的问题）。
//
// 用法（PowerShell）：
//   $env:FORMA_QEMU_SMP='4'; $env:FORMA_DAEMON_ITERS='12'; $env:FORMA_DAEMON_ARMS='kbd,nokbd'
//   node boot/test/smpdaemon.js
//
// 行为：
//   * 按 arms 轮流切换臂（kbd=挂 usb-kbd，nokbd=不挂），保证两臂在同一时段、同一负载下采样；
//   * 每次跑一个探针（默认轻量的 _loginstudy.js，单次 36–220 s），把
//     结果/耗时/崩溃签名 追加进 JSONL；重跑会继续追加（不覆盖）。
//
// 探针选择 FORMA_DAEMON_RUNNER=study(默认) | tests
//    study : boot/test/_loginstudy.js（快，输出 stage=shell/no-prompt/after-user）
//    tests : boot/test/run_tests.js <case>（正式用例，慢，一轮要拉起多次 QEMU）
//
// 单次结果字段：ts, arm, case, pass, secs, stage, fault（[FAULT] 的 rip，或 null）, exc（异常名或 null）
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..', '..');
const iters = parseInt(process.env.FORMA_DAEMON_ITERS || '12', 10);
const arms = (process.env.FORMA_DAEMON_ARMS || 'kbd,nokbd').split(',').map(s => s.trim()).filter(Boolean);
const cases = (process.env.FORMA_DAEMON_CASES || 'login').split(',').map(s => s.trim()).filter(Boolean);
const out = process.env.FORMA_DAEMON_OUT || path.join(__dirname, '_smpdaemon.jsonl');
const smp = process.env.FORMA_QEMU_SMP || '2';
const runner = process.env.FORMA_DAEMON_RUNNER || 'study';

let seq = 0;

function runStudy(arm, kase) {
    const idx = ++seq + 900; // 用大序号，避免和手工 _login_N.log 撞车
    const env = {
        ...process.env, FORMA_QEMU_SMP: smp, FORMA_RUN_IDX: String(idx),
        FORMA_NO_KBD: arm === 'nokbd' ? '1' : '0',
    };
    const logPath = path.join(__dirname, `_login_${idx}.log`);
    try { fs.unlinkSync(logPath); } catch {}
    const r = spawnSync(process.execPath, [path.join(__dirname, '_loginstudy.js')], {
        cwd: root, env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
    });
    const text = `${r.stdout || ''}\n${r.stderr || ''}`;
    const stage = (text.match(/stage=(\S+)/) || [])[1] || 'unknown';
    const log = fs.existsSync(logPath) ? fs.readFileSync(logPath, 'latin1') : '';
    const both = `${text}\n${log}`;
    const fm = both.match(/\[FAULT\] (pf|ud) rip outside code=0x([0-9a-f]+)/);
    const em = both.match(/KERNEL EXCEPTION: ([^\r\n]*)/);
    try { fs.unlinkSync(logPath); } catch {}
    return {
        pass: stage === 'shell', stage,
        fault: fm ? `${fm[1]}@0x${fm[2]}` : null,
        exc: em ? em[1].trim() : null,
    };
}

function runTests(arm, kase) {
    const env = { ...process.env, FORMA_QEMU_SMP: smp, FORMA_NO_KBD: arm === 'nokbd' ? '1' : '0' };
    const r = spawnSync(process.execPath, [path.join(__dirname, 'run_tests.js'), kase], {
        cwd: root, env, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024,
    });
    const text = `${r.stdout || ''}\n${r.stderr || ''}`;
    const fm = text.match(/\[FAULT\] (pf|ud) rip outside code=0x([0-9a-f]+)/);
    const em = text.match(/KERNEL EXCEPTION: ([^\r\n]*)/);
    return {
        pass: /\[PASS\]/.test(text) && !/\[FAIL\]/.test(text), stage: '-',
        fault: fm ? `${fm[1]}@0x${fm[2]}` : null,
        exc: em ? em[1].trim() : null,
    };
}

function main() {
    console.log(`[daemon] runner=${runner} smp=${smp} iters=${iters} arms=${arms.join('/')} cases=${cases.join('/')} out=${out}`);
    for (let i = 0; i < iters; i++) {
        const arm = arms[i % arms.length];
        const kase = cases[Math.floor(i / arms.length) % cases.length];
        process.stdout.write(`[daemon] ${i + 1}/${iters} arm=${arm} case=${kase} ... `);
        const t0 = Date.now();
        const body = runner === 'tests' ? runTests(arm, kase) : runStudy(arm, kase);
        const secs = Math.round((Date.now() - t0) / 1000);
        const rec = { ts: new Date().toISOString(), arm, case: kase, smp: Number(smp), secs, ...body };
        fs.appendFileSync(out, JSON.stringify(rec) + '\n', 'utf8');
        console.log(`pass=${rec.pass} stage=${rec.stage} ${secs}s fault=${rec.fault || '-'} exc=${rec.exc || '-'}`);
        // 一次命中即可判定"这个改动没用"——不必跑满（§12.27 的教训）。
        // FORMA_DAEMON_KEEP_GOING=1 时才继续跑完。
        if ((rec.fault || rec.exc) && process.env.FORMA_DAEMON_KEEP_GOING !== '1') {
            console.log('[daemon] hit an error -> stop early');
            break;
        }
    }
    console.log('[daemon] done');
}

main();
