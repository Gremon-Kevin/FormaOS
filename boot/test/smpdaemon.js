// smpdaemon.js — 长时间无人值守采样器（回答"是不是键盘/某开关的问题"这类需要 n≥10 的问题）。
//
// 用法（PowerShell）：
//   $env:FORMA_QEMU_SMP='4'; $env:FORMA_DAEMON_ITERS='20'; $env:FORMA_DAEMON_ARMS='kbd,nokbd'
//   node boot/test/smpdaemon.js
//
// 行为：
//   * 按 arms 轮流切换臂（kbd=挂 usb-kbd，nokbd=不挂），保证两臂在同一时段、同一负载下采样；
//   * 每次跑 boot/test/run_tests.js <case>，把 结果/耗时/崩溃签名 追加进 JSONL；
//   * 可随时中断；重跑会继续追加（不覆盖），统计用 smpstats.js。
//
// 单次结果字段：ts, arm, case, pass, secs, fault（[FAULT] 的 rip，或 null）, exc（异常名或 null）
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..', '..');
const iters = parseInt(process.env.FORMA_DAEMON_ITERS || '20', 10);
const arms = (process.env.FORMA_DAEMON_ARMS || 'kbd,nokbd').split(',').map(s => s.trim()).filter(Boolean);
const cases = (process.env.FORMA_DAEMON_CASES || 'hello').split(',').map(s => s.trim()).filter(Boolean);
const out = process.env.FORMA_DAEMON_OUT || path.join(__dirname, '_smpdaemon.jsonl');
const smp = process.env.FORMA_QEMU_SMP || '2';

function runOnce(arm, kase) {
    const env = { ...process.env, FORMA_QEMU_SMP: smp, FORMA_NO_KBD: arm === 'nokbd' ? '1' : '0' };
    const t0 = Date.now();
    const r = spawnSync(process.execPath, [path.join(__dirname, 'run_tests.js'), kase], {
        cwd: root, env, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024,
    });
    const secs = Math.round((Date.now() - t0) / 1000);
    const text = `${r.stdout || ''}\n${r.stderr || ''}`;
    const pass = /\[PASS\]/.test(text) && !/\[FAIL\]/.test(text);
    const fm = text.match(/\[FAULT\] (pf|ud) rip outside code=0x([0-9a-f]+)/);
    const em = text.match(/KERNEL EXCEPTION: ([^\r\n]*)/);
    return {
        ts: new Date().toISOString(), arm, case: kase, smp: Number(smp), pass,
        secs, fault: fm ? `${fm[1]}@0x${fm[2]}` : null,
        exc: em ? em[1].trim() : null,
    };
}

// 崩溃/异常在日志里的可读原因（便于回头定位，不必翻全量串口）
function main() {
    console.log(`[daemon] smp=${smp} iters=${iters} arms=${arms.join('/')} cases=${cases.join('/')} out=${out}`);
    for (let i = 0; i < iters; i++) {
        const arm = arms[i % arms.length];
        const kase = cases[Math.floor(i / arms.length) % cases.length];
        console.log(`[daemon] ${i + 1}/${iters} arm=${arm} case=${kase} ...`);
        const rec = runOnce(arm, kase);
        fs.appendFileSync(out, JSON.stringify(rec) + '\n', 'utf8');
        console.log(`[daemon]   -> pass=${rec.pass} ${rec.secs}s fault=${rec.fault || '-'} exc=${rec.exc || '-'}`);
    }
    console.log('[daemon] done');
}

main();
