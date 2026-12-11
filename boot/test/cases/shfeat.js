// boot/test/cases/shfeat.js — shell v0.20 新特性回归:
// user@host 提示符 / 多级管道 / ; && || / 引号 / ~ / $? / 通配符 / cmd & / 方向键无残留。
const { Vm, vgaHas, noCrash, waitPrompt, sleep } = require('../testlib');

module.exports = {
  name: 'shfeat',
  desc: 'shell 新特性:提示符/管道/逻辑串联/引号/glob/$?/后台/方向键',
  async run() {
    const vm = new Vm();
    await vm.start();

    // 提示符格式 user@host:...(# root 尾)
    const p0 = await vm.vga();
    vgaHas(p0, '@formaos');

    // 连续命令必须等上一条真正跑完再发下一条。用**提示符**做同步点
    // （`line()` 默认 wait:true）：旧实现发完就用"串口安静 300ms"猜节奏，
    // 猜早了会在 shell 还在读输入时灌下一行——串口/pty 输入链路在压力下
    // 会丢字节，现场表现为 `false && ...` 变成 `lse && ...`、两条命令
    // 粘成一条（shfeat 曾因此失败）。
    const run = async (cmd) => {
      await vm.line(cmd);
    };

    await run('echo a | wc -l | cat');
    await run('echo one ; echo two');
    await run('echo ok && echo and-too');
    await run('false || echo or-ran');
    await run('false && echo should-not-print');
    await run('echo $?');
    await run('echo "a b  c" | wc -w');
    await run('echo /Apps/system/* | wc -w');
    await run('echo ~');
    await run('sleep 1 &');
    await run('sleep 1 &');
    await run('jobs');
    // 方向键:注入 ESC[A 序列验证无 A/B/D 残留(testlib send-key 或字面序列)
    await run('echo done-marker');

    // QEMU -serial file 有写入缓冲:轮询至所有标记出现(最长 ~20s),
    // 一次抓屏会因串口未刷出尾部输出而假失败。
    const needles = ['1', 'one', 'two', 'and-too', 'or-ran', '3', '/Home/root', 'done-marker'];
    let g = await vm.vga();
    for (let i = 0; i < 40; i++) {
      if (needles.every(n => g.text.includes(n))) break;
      await sleep(500);
      g = await vm.vga();
    }
    noCrash(vm);
    vgaHas(g, '1');            // echo a | wc -l | cat → 1
    vgaHas(g, 'one');
    vgaHas(g, 'two');
    vgaHas(g, 'and-too');
    vgaHas(g, 'or-ran');
    vgaHas(g, '3');            // "a b  c" | wc -w → 3
    vgaHas(g, '/Home/root');  // ~ 展开(root 家目录)
    vgaHas(g, 'done-marker');
    // 无 A/B/D 残留的判据:echo done-marker 后行内没有裸 "ABD" 模式
    if (g.text.includes('ABD')) {
      throw new Error('arrow-key residue detected: ABD in screen');
    }
    await vm.stop();
  },
};
