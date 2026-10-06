// netstd M4 验收:登录 → netstd(std::net loopback UDP)→ 串口判读。
const { Vm, sleep } = require('../testlib');

(async () => {
  const vm = new Vm({ authenticate: false });
  await vm.start();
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
  let done = false;
  for (let attempt = 0; attempt < 2 && !done; attempt++) {
    await vm.type('netstd'); await vm.key('ret');
    done = await waitSerial(/netstd: all green|\[FAIL\]/, 30, 2000);
  }
  if (!done) throw new Error('netstd output not seen');
  const s = vm.serial();
  const passes = (s.match(/\[PASS\]/g) || []).length;
  const fails = (s.match(/\[FAIL\]/g) || []).length;
  console.log('NETSTD passes=', passes, 'fails=', fails);
  try { await vm.stop(); } catch {}
  if (fails > 0) { console.error('NETSTD FAILED'); process.exit(1); }
  console.log('M4 DONE');
})().catch(e => { console.error('FATAL:', e.message); try { vm.stop(); } catch {} process.exit(1); });
