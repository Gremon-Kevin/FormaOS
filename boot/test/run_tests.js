// boot/test/run_tests.js — 测试运行器：串行跑 boot/test/cases/ 下所有用例，输出汇总
//
// 用法：
//   node boot/test/run_tests.js              跑全部用例
//   node boot/test/run_tests.js boot hello   只跑指定用例（按文件名去扩展名）
//
// 每个用例模块导出 { name, desc, run:async()=>void }；run 抛异常即 FAIL。

'use strict';
const fs   = require('fs');
const path = require('path');
const { stopAllVms, resetAllVms } = require('./testlib');

const TESTS_DIR = path.join(__dirname, 'cases');

async function main() {
  const filter = process.argv.slice(2);
  const files = fs.readdirSync(TESTS_DIR)
    .filter(f => f.endsWith('.js'))
    .filter(f => filter.length === 0 || filter.includes(path.basename(f, '.js')))
    .sort();

  if (files.length === 0) { console.log('没有匹配的用例'); process.exit(1); }

  const results = [];
  for (const f of files) {
    const mod = require(path.join(TESTS_DIR, f));
    const name = mod.name || path.basename(f, '.js');
    process.stdout.write(`\n[RUN ] ${name} — ${mod.desc || ''}\n`);
    const t0 = Date.now();
    try {
      await mod.run();
      const ms = Date.now() - t0;
      console.log(`[PASS] ${name} (${ms}ms)`);
      results.push({ name, ok: true, ms });
    } catch (e) {
      const ms = Date.now() - t0;
      console.log(`[FAIL] ${name} (${ms}ms): ${e.message}`);
      results.push({ name, ok: false, ms, err: e.message });
    }
    // 每个测试后无条件重置:取证类测试(bootprobe 等)会 quit+kill 共享
    // QEMU,复用已死实例会让后续测试全部打在死 socket 上(曾致 shfeat
    // 假三重错误)。
    await resetAllVms();
  }

  const pass = results.filter(r => r.ok).length;
  const fail = results.length - pass;
  console.log('\n========== 测试汇总 ==========');
  for (const r of results) {
    console.log(`  ${r.ok ? 'PASS' : 'FAIL'}  ${r.name.padEnd(16)} ${r.ms}ms${r.ok ? '' : '  <- ' + r.err.split('\n')[0]}`);
    if (!r.ok) {
      // 完整错误里有 VGA/串口尾部,是定位失败的唯一线索,不要吞掉。
      for (const line of r.err.split('\n').slice(1)) console.log(`        ${line}`);
    }
  }
  console.log(`==============================`);
  console.log(`总计 ${results.length}  通过 ${pass}  失败 ${fail}`);
  await stopAllVms();
  process.exit(fail === 0 ? 0 : 1);
}

main().catch(e => { console.error('运行器错误:', e); process.exit(2); });
