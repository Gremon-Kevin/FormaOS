// 风暴捕获循环:反复启动,检测失败签名/探测器命中,最多 N 轮。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');
const path = require('path');

(async () => {
  const maxRounds = parseInt(process.env.ROUNDS || '8');
  for (let round = 1; round <= maxRounds; round++) {
    const vm = new Vm();
    try {
      await vm.start();
      // 等登录提示或失败风暴签名
      let caught = null;
      for (let i = 0; i < 120; i++) {
        const s = vm.serial();
        if (/PMM\] dec on zero|PMM\] free with refs|refcount ZERO/.test(s)) { caught = 'DETECTOR'; break; }
        if (/image load failed|seek errno|dependency load failed/.test(s)) { caught = 'STORM'; break; }
        if (/FormaOS login:/.test(s) && i > 30) { break; } // 正常完成
        await sleep(500);
      }
      const s = vm.serial();
      const hits = (s.match(/PMM\] dec on zero|PMM\] free with refs|refcount ZERO/g) || []).length;
      const fails = (s.match(/image load failed|seek errno/g) || []).length;
      console.log(`round ${round}: caught=${caught} detector=${hits} fails=${fails} len=${s.length}`);
      if (caught) {
        const out = path.join(__dirname, `_storm_round${round}.log`);
        fs.writeFileSync(out, s);
        console.log('saved ' + out);
        // 打印探测器上下文
        const idx = s.search(/PMM\] dec on zero|PMM\] free with refs|refcount ZERO/);
        if (idx >= 0) console.log('--- detector context ---\n' + s.slice(Math.max(0, idx - 600), idx + 800));
        const fidx = s.search(/image load failed|seek errno/);
        if (fidx >= 0) console.log('--- storm context ---\n' + s.slice(Math.max(0, fidx - 400), fidx + 600));
        await vm.stop();
        break;
      }
      await vm.stop();
    } catch (e) {
      console.log(`round ${round}: ERR ${e.message}`);
      try { await vm.stop(); } catch {}
    }
  }
  console.log('LOOP_DONE');
})().catch(e => { console.error('FATAL', e.message); process.exit(1); });
