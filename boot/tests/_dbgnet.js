// nettest M2 验收:登录 → nettest(loopback UDP 8 项)→ 串口判读 all green。
const { Vm, sleep } = require('../testlib');

(async () => {
  let vm;
  const makeVm = () => { vm = new Vm({ authenticate: false }); return vm; };
  await makeVm().start();
  const t0 = Date.now();
  const waitSerial = async (re, tries, stepMs) => {
    for (let j = 0; j < tries; j++) {
      if (re.test(vm.serial())) return true;
      await sleep(stepMs);
    }
    return false;
  };
  if (!(await waitSerial(/FormaOS login:/, 90, 2000))) throw new Error('no login prompt');
  console.log('LOGIN PROMPT at', ((Date.now() - t0) / 1000) | 0, 's');
  await vm.type('root'); await vm.key('ret');
  if (!(await waitSerial(/Password/, 30, 2000))) throw new Error('no password prompt');
  await vm.type('root'); await vm.key('ret');
  if (!(await waitSerial(/root@formaos/, 40, 2000))) throw new Error('no shell');
  console.log('SHELL at', ((Date.now() - t0) / 1000) | 0, 's');
  // nettest(短命令,失败重试一次)
  let done = false;
  for (let attempt = 0; attempt < 2 && !done; attempt++) {
    await vm.type('nettest'); await vm.key('ret');
    done = await waitSerial(/nettest: all green|\[FAIL\]/, 90, 2000);
  }
  if (!done) {
    const tail = vm.serial().split('\n').slice(-40).join('\n');
    console.log('SERIAL TAIL:\n' + tail);
    throw new Error('nettest output not seen');
  }
  const s = vm.serial();
  for (const line of s.split('\n')) {
    if (/\[FAIL\]|\[PASS\]|\[INFO\]|nettest/i.test(line)) console.log('SER> ' + line.trim());
  }
  const passes = (s.match(/\[PASS\]/g) || []).length;
  const fails = (s.match(/\[FAIL\]/g) || []).length;
  console.log('NETTEST passes=', passes, 'fails=', fails);
  try { await vm.stop(); } catch {}
  if (fails > 0 || passes < 8) { console.error('NETTEST FAILED'); process.exit(1); }
  console.log('M2 DONE');
  process.exit(0);
})().catch(e => { console.error('FATAL:', e.message); try { require('fs').writeFileSync(__dirname + '/_dbgnet.serial.log', vm.serial()); vm.stop(); } catch {} process.exit(1); });
