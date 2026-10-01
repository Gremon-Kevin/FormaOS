// 诊断脚本:完整 shfeat 命令集,逐行打印进度与屏幕尾,定位 done-marker 丢失点。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm();
  await vm.start();
  const lines = [
    'echo a | wc -l | cat',
    'echo one ; echo two',
    'echo ok && echo and-too',
    'false || echo or-ran',
    'false && echo should-not-print',
    'echo $?',
    'echo "a b  c" | wc -w',
    'echo /System/bin/* | wc -w',
    'echo ~',
    'sleep 1 &',
    'sleep 1 &',
    'jobs',
    'echo done-marker',
  ];
  for (const line of lines) {
    console.log('== line: [' + line + ']');
    await vm.line(line);
    const g = await vm.vga();
    const tail = g.text.trim().split('\n').slice(-4).join(' | ');
    console.log('== tail: ' + tail);
  }
  await sleep(8000);
  const g = await vm.vga();
  console.log('=== FINAL tail ===');
  console.log(g.text.trim().split('\n').slice(-6).join('\n'));
  await vm.stop();
})().catch(e => { console.error('ERR', e.message); process.exit(1); });
