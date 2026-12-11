// greetd 登录管理器实机验收（0013 §12.7 的串口行 + 关键帧截图）。
//
// 走 HID（GUI 目标里 seat 只认 USB 键盘流；串口是 tty 的输入源）。
// 每一步都落一帧 PPM，失败时把串口尾部打到 stdout，方便直接看卡在哪。
//
// 用法：node _greetrun.js [密码]
//   node _greetrun.js           # 默认口令 root
//   FORMA_QEMU_ACCEL=tcg node _greetrun.js
const fs = require('fs');
const path = require('path');

process.env.FORMA_TEST_INPUT = 'hid';

const { Vm, sleep } = require('./testlib');

const PASS = process.argv[2] || process.env.FORMA_GREET_PASS || 'root';

let vm = null;
const marks = [];

function log(s) {
    console.log(`[greetrun] ${s}`);
}

async function waitSerial(needle, ms, label) {
    const end = Date.now() + ms;
    while (Date.now() < end) {
        if (vm.serial().includes(needle)) {
            marks.push(`${label}: ${needle}`);
            log(`OK ${label}`);
            return true;
        }
        await sleep(200);
    }
    throw new Error(`超时 ${(ms / 1000) | 0}s 等不到 "${needle}"（${label}）`);
}

async function shot(name) {
    const f = await vm.screendump(name);
    if (!f) {
        log(`帧 ${name} 失败`);
        return;
    }
    // screendump 异步写文件：文件一出现就读会拿到半张（头里写 1920×1080、
    // 实际只有前几百行），表现成"屏幕全黑"。等大小稳定。
    let last = -1;
    for (let i = 0; i < 120; i++) {
        const size = fs.existsSync(f) ? fs.statSync(f).size : 0;
        if (size === last && size > 0) break;
        last = size;
        await sleep(150);
    }
    log(`帧 ${name} ${last}B`);
}

function tailSerial(n = 6000) {
    const s = vm ? vm.serial() : '';
    console.log('--- SERIAL TAIL ---');
    console.log(s.slice(-n));
    console.log('--- END ---');
}

(async () => {
    const t0 = Date.now();
    vm = new Vm({ smp: 4, target: 'gui', authenticate: false, mem: '1G' });
    log(`boot smp=${vm.smp} mem=${vm.mem} input=hid`);
    await vm.start();
    log('QMP up');

    // ① 登录页上屏
    await waitSerial('[greetd] login window up', 240000, '登录页');
    log(`首个 UI 帧 ${((Date.now() - t0) / 1000).toFixed(1)}s`);
    await sleep(2500);
    await shot('_g1_account.ppm');

    // ② 账户页 → 密码页
    await vm.key('ret');
    await sleep(900);
    await shot('_g2_password.ppm');

    // ③ 输入口令（遮蔽回显）
    await vm.type(PASS);
    await sleep(400);
    await shot('_g3_typed.ppm');

    // ④ 认证
    await vm.key('ret');
    const okSession = await (async () => {
        const end = Date.now() + 45000;
        while (Date.now() < end) {
            const s = vm.serial();
            if (s.includes('[greetd] sessiond pid=')) return true;
            if (s.includes('[greetd] unlock failed')) return false;
            await sleep(200);
        }
        return null;
    })();
    if (okSession === null) {
        await shot('_g4_auth_timeout.ppm');
        throw new Error('认证 45s 无结论（既没 sessiond 也没 unlock failed）');
    }
    await shot('_g4_after.ppm');
    if (!okSession) throw new Error(`口令 "${PASS}" 被拒（串口有 unlock failed）`);
    marks.push('认证通过');

    // ⑤ 会话起来（dockd + workbench）
    await waitSerial('WORKBENCH READY', 180000, 'Workbench');
    await sleep(2500);
    await shot('_g5_desktop.ppm');

    // ⑥ Alt+L 锁屏
    await vm.key('alt+l');
    const locked = await (async () => {
        const end = Date.now() + 20000;
        while (Date.now() < end) {
            const s = vm.serial();
            if (s.includes('[greetd] lock window up')) return 'window';
            if (s.includes('[greetd] lock requested')) return 'request';
            await sleep(150);
        }
        return null;
    })();
    log(`锁屏触发: ${locked}`);
    if (locked) {
        await sleep(1500);
        await shot('_g6_lock.ppm');
        marks.push('锁屏窗口');
        // 锁定期间 Alt+Tab 应被 compd 吞掉：发一次，不应出现窗口切换日志。
        await vm.key('alt+tab');
        await sleep(800);
    }

    // ⑦ 解锁
    if (locked) {
        await vm.type(PASS);
        await sleep(300);
        await vm.key('ret');
        await waitSerial('[greetd] unlocked user=', 30000, '解锁');
        await sleep(1800);
        await shot('_g7_unlocked.ppm');
    }

    // ⑧ 锁定态「切换账户」→ 确认框 → 结束会话回账户页（§6.7 / §8 P3）
    await vm.key('alt+l');
    await waitSerial('[greetd] lock window up', 20000, '二次锁屏');
    await sleep(1200);
    // mouseMove 收的是 USB tablet 的绝对坐标（0..32767），不是像素。
    const ax = Math.round((960 / 1920) * 32767);
    const ay = Math.round((761 / 1080) * 32767);
    await vm.mouseMove(ax, ay);
    await sleep(250);
    await vm.mouseButton(true);
    await sleep(120);
    await vm.mouseButton(false);
    await sleep(900);
    await shot('_g8_confirm.ppm');
    // 默认焦点「取消」，Tab 挪到「切换账户」，回车确认。
    await vm.key('tab');
    await sleep(300);
    await vm.key('ret');
    await waitSerial('[greetd] session ended, back to login', 20000, '注销回账户页');
    await sleep(1500);
    await shot('_g9_back_to_login.ppm');

    log(`全部通过，用时 ${((Date.now() - t0) / 1000).toFixed(1)}s`);
    console.log('MARKS: ' + marks.join(' | '));
    fs.writeFileSync('_gserial.txt', vm.serial());
    await vm.stop();
    process.exit(0);
})().catch(async e => {
    console.error('[greetrun] FAIL: ' + (e && e.message ? e.message : e));
    try { await shot('_g_fail.ppm'); } catch {}
    if (vm) fs.writeFileSync('_gserial.txt', vm.serial());
    tailSerial();
    try { if (vm) await vm.stop(); } catch {}
    process.exit(1);
});
