// 快速诊断：只启动到登录页，落串口全文 + 一帧，然后退出。
// node _greetboot.js [秒数]
const fs = require('fs');
process.env.FORMA_TEST_INPUT = 'hid';
const { Vm, sleep } = require('./testlib');

const extra = Number(process.argv[2] || 4);

(async () => {
    const vm = new Vm({ smp: 4, target: 'gui', authenticate: false, mem: '1G' });
    await vm.start();
    const end = Date.now() + 180000;
    while (Date.now() < end && !vm.serial().includes('[greetd] login window up')) await sleep(200);
    const hit = vm.serial().includes('[greetd] login window up');
    console.log(`login window up = ${hit}`);
    await sleep(extra * 1000);
    await vm.screendump('_gb.ppm');
    // screendump 是异步写文件：文件一出现就读会拿到半张（PPM 头声明
    // 1920×1080、实际只有前几百行），看起来像"屏幕全黑"。等文件不再长大。
    let last = -1;
    for (let i = 0; i < 100; i++) {
        const sz = fs.existsSync('_gb.ppm') ? fs.statSync('_gb.ppm').size : 0;
        if (sz === last && sz > 0) break;
        last = sz;
        await sleep(150);
    }
    console.log(`ppm ${last}B (期望 ${1920 * 1080 * 3 + 32}B 左右)`);
    fs.writeFileSync('_gserial.txt', vm.serial());
    console.log(`serial ${vm.serial().length}B -> _gserial.txt`);
    await vm.stop();
    process.exit(0);
})().catch(e => {
    console.error('FAIL ' + e.message);
    process.exit(1);
});
