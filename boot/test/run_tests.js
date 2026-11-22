// boot/test/run_tests.js — 测试运行器：串行跑 boot/test/cases/ 下所有用例，输出汇总
//
// 用法：
//   node boot/test/run_tests.js              跑全部用例
//   node boot/test/run_tests.js boot hello   只跑指定用例（按文件名去扩展名）
//
// 每个用例模块导出 { name, desc, run:async()=>void }；run 抛异常即 FAIL。

'use strict';
const fs   = require('fs');
const os   = require('os');
const path = require('path');
const { stopAllVms, resetAllVms, activeVmInfo } = require('./testlib');

const TESTS_DIR = path.join(__dirname, 'cases');
const SOURCE_DISK = path.join(__dirname, '..', '..', 'disk.img');

async function main() {
  // 清掉上一次被中断的构建留下的临时镜像/临时 rootfs 目录。
  //
  // 这些残留会让下一次 build.js 判定"镜像未变"而跳过重打包，或让测试用到
  // 半写的 disk.img —— 表现是卡在登录（实测误判过 PATH_MAX 与
  // SCHED_SPORADIC 两次"改动致命"）。启动时清一遍，代价可忽略。
  {
    let removed = 0;
    const root = path.join(__dirname, "..", "..");
    try {
      for (const name of fs.readdirSync(root)) {
        if (name.startsWith("disk.img.tmp-")) {
          try { fs.rmSync(path.join(root, name), { force: true }); removed++; } catch {}
        }
      }
    } catch {}
    const imgDir = path.join(__dirname, "..", "image");
    try {
      for (const name of fs.readdirSync(imgDir)) {
        if (name.startsWith(".redoxfs-image-")) {
          try { fs.rmSync(path.join(imgDir, name), { recursive: true, force: true }); removed++; } catch {}
        }
      }
    } catch {}
    if (removed > 0) console.log(`[clean] 清理了 ${removed} 个残留构建产物`);
  }
  if (!fs.existsSync(SOURCE_DISK)) {
    console.error(`缺少 disk.img（${SOURCE_DISK}）：先运行 node build.js`);
    process.exit(2);
  }
  if (fs.statSync(SOURCE_DISK).size < 64 * 1024 * 1024) {
    console.error("disk.img 体积异常，疑似构建被中断；请重新 node build.js");
    process.exit(2);
  }
  const filter = process.argv.slice(2);
  const files = fs.readdirSync(TESTS_DIR)
    .filter(f => f.endsWith('.js'))
    .filter(f => filter.length === 0 || filter.includes(path.basename(f, '.js')))
    .sort();

  if (files.length === 0) { console.log('没有匹配的用例'); process.exit(1); }

  const results = [];
  for (const [index, f] of files.entries()) {
    // 每个用例使用独立的 disk.img 副本：前一个用例的 fs 写入/rename/journal
    // 残留会污染后一个用例（已知 KI-4），全量跑时表现为随机 #PF/超时。
    const tempDisk = path.join(os.tmpdir(), `forma-test-${process.pid}-${index}.img`);
    fs.copyFileSync(SOURCE_DISK, tempDisk);
    process.env.FORMA_TEST_DISK = tempDisk;
    const mod = require(path.join(TESTS_DIR, f));
    const name = mod.name || path.basename(f, '.js');
    process.stdout.write(`\n[RUN ] ${name} — ${mod.desc || ''}\n`);
    const t0 = Date.now();
    // 5s 心跳：显示 VM 串口是否还在增长、QEMU 是否已退出、最后一行是什么。
    // 真正的失败判据仍是 30s 串口静默看门狗 / QEMU 退出检查。
    const heartbeat = setInterval(() => {
      const ms = Date.now() - t0;
      console.log(`  [....] ${name} ${ms}ms  ${activeVmInfo()}`);
    }, 5000);
    try {
      // 同名用例连跑时，第二个 VM 偶发卡在登录（VM 生命周期问题，与被测代码
      // 无关）。只对『登录失败/未出提示符』这类环境性失败重试一次；真正的断言
      // 失败不重试，避免掩盖回归。
      // 只看错误首行：断言失败会把整段 VGA/串口尾部塞进 message，里面
      // 必然含 "FormaOS login:"，用全文匹配会把真断言失败误判成登录抖动，
      // 重试一次再停摆（实测 shfeat 因此多烧 30s+）。
      const envFlake = (e) => {
        const msg = String(e.message || '');
        const first = msg.split('\n')[0];
        // QEMU 11.0.3 的 host bug：TCG 下偶发 `bql_lock_impl` 断言把整个
        // QEMU 进程 abort（与被测内核无关）。重试一次。
        if (/bql_lock_impl|assertion failed: \(!bql_locked\(\)\)/.test(msg)) return true;
        return /login failed|FormaOS login|未获得 root shell/.test(first);
      };
      let attempt = 0;
      for (;;) {
        try {
          await mod.run();
          break;
        } catch (e) {
          attempt += 1;
          // 串口静默停摆不是环境抖动，不重试：直接带着最后场景失败。
          if (e.isStall || attempt >= 2 || !envFlake(e)) throw e;
          console.log('[warn] ' + name + ' 首次因环境性登录失败重试');
          await resetAllVms();
        }
      }
      const ms = Date.now() - t0;
      console.log(`[PASS] ${name} (${ms}ms)`);
      results.push({ name, ok: true, ms });
    } catch (e) {
      const ms = Date.now() - t0;
      console.log(`[FAIL] ${name} (${ms}ms): ${e.message}`);
      results.push({ name, ok: false, ms, err: e.message });
    } finally {
      clearInterval(heartbeat);
      // 每个测试后无条件重置:取证类测试(bootprobe 等)会 quit+kill 共享
      // QEMU,复用已死实例会让后续测试全部打在死 socket 上(曾致 shfeat
      // 假三重错误)。
      await resetAllVms();
      delete process.env.FORMA_TEST_DISK;
      const last = results[results.length - 1];
      if (!(process.env.FORMA_KEEP_DISK === '1' && last && !last.ok)) {
        try { fs.rmSync(tempDisk, { force: true }); } catch {}
      } else {
        console.log(`  [keep] ${tempDisk}`);
      }
    }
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
