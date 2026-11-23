// tools/soak.js — 概率型回归（soak）：核心 19 × N、fpm × N、udrvprobe × N。
//
// 单次通过说明不了低频问题（本次会话的 USB/调度/输入链路故障都是 1/10~1/24）。
// 这个脚本把重复跑固化成门禁：
//   * 每轮独立进程跑 `boot/test/run_tests.js`，互不继承 QEMU/端口状态；
//   * `FORMA_KEEP_SERIAL=1` 保留完整串口，失败时连同 stdout 一起归档到
//     `target/soak-<时间>/`（失败现场默认只带 30 行，不够定位）；
//   * `FORMA_KEEP_DISK=1` 让 runner 在失败时保留该轮的 rootfs 副本；
//   * 汇总每轮 PASS/FAIL，任何失败退出码为 1。
//
// 用法：
//   node tools/soak.js                     # 核心 10 轮 + fpm 20 + udrvprobe 20
//   node tools/soak.js --core 2 --fpm 3 --udrv 3
//   node tools/soak.js --core 0 --fpm 20   # 只跑 fpm
//
// 说明：核心用例按**整批**跑（贴近日常回归，覆盖用例间交互）；fpm/udrvprobe
// 单独跑，便于把串口/磁盘归档到具体用例。

'use strict';
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const TEST_DIR = path.join(ROOT, 'boot', 'test');

const CORE_CASES = [
  'shell', 'shscript', 'timedwaitprobe', 'pselectprobe', 'hello', 'forktest',
  'isolation', 'nettest', 'stdtest', 'stdthread', 'shfeat', 'v10probe',
  'sigintrprobe', 'iommu', 'udrvprobe', 'volumes', 'netdrv', 'netdrv_kill',
  'fpmd_kill',
];

function argInt(name, dflt) {
  const i = process.argv.indexOf(`--${name}`);
  if (i < 0) return dflt;
  const v = Number(process.argv[i + 1]);
  if (!Number.isFinite(v) || v < 0) throw new Error(`--${name} 需要非负整数`);
  return Math.floor(v);
}

function stamp() {
  const d = new Date();
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
}

function cleanKeptSerials() {
  for (const f of fs.readdirSync(TEST_DIR)) {
    if (f.startsWith('_serial_keep_')) {
      try { fs.rmSync(path.join(TEST_DIR, f), { force: true }); } catch {}
    }
  }
}

function archiveFailure(outDir, tag) {
  let n = 0;
  for (const f of fs.readdirSync(TEST_DIR)) {
    if (!f.startsWith('_serial_keep_')) continue;
    n += 1;
    fs.copyFileSync(path.join(TEST_DIR, f), path.join(outDir, `${tag}-serial-${n}.log`));
  }
  return n;
}

/// 跑一次 run_tests（一个用例或一组用例），返回 {ok, ms, log}。
function runOnce(outDir, tag, cases) {
  cleanKeptSerials();
  const t0 = Date.now();
  const r = spawnSync(process.execPath, ['boot/test/run_tests.js', ...cases], {
    cwd: ROOT,
    env: {
      ...process.env,
      FORMA_KEEP_SERIAL: '1',
      FORMA_KEEP_DISK: '1',
    },
    encoding: 'utf8',
    maxBuffer: 128 * 1024 * 1024,
  });
  const ms = Date.now() - t0;
  const log = `${r.stdout || ''}${r.stderr || ''}`;
  fs.writeFileSync(path.join(outDir, `${tag}.log`), log);
  const ok = r.status === 0;
  if (!ok) {
    const n = archiveFailure(outDir, tag);
    console.log(`  [keep] ${tag}: serial=${n}`);
  }
  return { ok, ms, log };
}

function footer(log) {
  return log
    .split(/\r?\n/)
    .filter((l) => /^  (PASS|FAIL)  /.test(l))
    .join('\n');
}

async function phase(outDir, name, cases, rounds) {
  const runs = [];
  for (let i = 1; i <= rounds; i += 1) {
    const tag = `${name}-${String(i).padStart(2, '0')}`;
    const r = runOnce(outDir, tag, cases);
    runs.push(r);
    const mark = r.ok ? 'PASS' : 'FAIL';
    console.log(`[${mark}] ${tag} (${(r.ms / 1000).toFixed(1)}s)`);
    if (!r.ok) console.log(footer(r.log).split('\n').map((l) => `      ${l}`).join('\n'));
  }
  return runs;
}

async function main() {
  const coreRounds = argInt('core', 10);
  const fpmRounds = argInt('fpm', 20);
  const udrvRounds = argInt('udrv', 20);
  const build = process.argv.includes('--build');
  const outDir = path.join(ROOT, 'target', `soak-${stamp()}`);
  fs.mkdirSync(outDir, { recursive: true });
  console.log(`[soak] out=${outDir}`);
  console.log(`[soak] core=${coreRounds} fpm=${fpmRounds} udrvprobe=${udrvRounds}`);

  if (build) {
    console.log('[soak] 构建测试镜像（node build.js test fpm）...');
    const r = spawnSync(process.execPath, ['build.js', 'test', 'fpm'], {
      cwd: ROOT,
      env: { ...process.env, FORMA_KEEP_SERIAL: '1' },
      encoding: 'utf8',
      maxBuffer: 128 * 1024 * 1024,
    });
    fs.writeFileSync(path.join(outDir, 'build.log'), `${r.stdout || ''}${r.stderr || ''}`);
    if (r.status !== 0) {
      console.error('[soak] 构建失败，详见 build.log');
      process.exit(2);
    }
  }
  if (!fs.existsSync(path.join(ROOT, 'disk.img'))) {
    console.error('[soak] 缺少 disk.img：先 `node build.js test fpm` 或带 --build');
    process.exit(2);
  }

  const groups = [];
  if (coreRounds > 0) groups.push(['core', await phase(outDir, 'core', CORE_CASES, coreRounds)]);
  if (fpmRounds > 0) groups.push(['fpm', await phase(outDir, 'fpm', ['fpm'], fpmRounds)]);
  if (udrvRounds > 0) groups.push(['udrvprobe', await phase(outDir, 'udrvprobe', ['udrvprobe'], udrvRounds)]);

  let total = 0;
  let failed = 0;
  console.log('\n========== soak 汇总 ==========');
  for (const [name, runs] of groups) {
    const ok = runs.filter((r) => r.ok).length;
    total += runs.length;
    failed += runs.length - ok;
    console.log(`  ${name.padEnd(10)} PASS ${ok}/${runs.length}`);
    for (let i = 0; i < runs.length; i += 1) {
      if (!runs[i].ok) console.log(`    FAIL ${name}-${String(i + 1).padStart(2, '0')} -> ${outDir}`);
    }
  }
  console.log(`总计 ${total}  通过 ${total - failed}  失败 ${failed}`);
  console.log(`现场: ${outDir}`);
  process.exit(failed === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error('[soak] 运行器错误:', e);
  process.exit(2);
});
