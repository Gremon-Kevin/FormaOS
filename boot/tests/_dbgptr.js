// 指针渲染冒烟:boot → QMP abs 事件移动 usb-tablet → pmem 对比
// framebuffer 指定窗口出现非零像素(白色 sprite)→ PASS。
// 分辨率 1920x1080 scale=2,sprite 18x24;目标点 (960,988)(底部空区)。
const { Vm, sleep } = require('../testlib');

const FB = 0x80000000;
const STRIDE = 1920;
const TX = 960, TY = 988;           // 期望指针落点
const ROWS = 30, COLS = 40;         // 采样窗口
const ADDR = FB + TY * STRIDE * 4 + TX * 4;
const SIZE = ROWS * STRIDE * 4;

function nonzero(buf) {
    let n = 0;
    for (let i = 0; i + 3 < buf.length; i += 4) {
        const v = buf.readUInt32LE(i);
        if (v !== 0) n++;
    }
    return n;
}

(async () => {
    const vm = new Vm({ authenticate: false });
    await vm.start();
    // 等 boot 稳定(devmgr 起来后轮询才生效)
    for (let i = 0; i < 30; i++) {
        await sleep(2000);
        if (vm.serial().includes('FormaOS login')) break;
    }
    await sleep(5000);
    const before = await vm.pmem(ADDR, SIZE);
    // QMP abs 移动到 (0.5, 0.917) → (960, 988)
    const ev = { execute: 'input-send-event', arguments: { events: [
        { type: 'abs', data: { axis: 'x', value: 16383 } },
        { type: 'abs', data: { axis: 'y', value: 30000 } },
    ] } };
    for (let round = 0; round < 5; round++) {
        vm.sock.write(JSON.stringify(ev) + '\n');
        await sleep(700);
    }
    await sleep(2000);
    const after = await vm.pmem(ADDR, SIZE);
    const b = nonzero(before), a = nonzero(after);
    console.log(`window nonzero px: before=${b} after=${a}`);
    console.log(a > 20 ? 'POINTER RENDERED: PASS' : 'POINTER NOT VISIBLE: FAIL');
    try { await vm.stop(); } catch {}
})().catch(e => { console.error('FATAL:', e.message); process.exit(1); });
