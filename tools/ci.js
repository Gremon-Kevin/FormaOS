#!/usr/bin/env node
// 最小 CI 入口：架构/ABI 检查 + 一组快速、确定性的 QEMU 回归。
// 用法：node tools/ci.js [test names...]
// 默认：hello statprobe rlimprobe shell
const { spawnSync } = require('child_process');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const env = {
  ...process.env,
  FORMA_OFFLINE: process.env.FORMA_OFFLINE || '1',
  CARGO_NET_OFFLINE: process.env.CARGO_NET_OFFLINE || 'true',
};

function run(args) {
  console.log(`\n[ci] ${args.join(' ')}`);
  const r = spawnSync('node', args, { cwd: ROOT, env, stdio: 'inherit' });
  if (r.status !== 0) process.exit(r.status || 1);
}

run(['build.js', 'check']);
const tests = process.argv.slice(2);
run(['build.js', 'test', ...(tests.length ? tests : ['hello', 'statprobe', 'rlimprobe', 'shell'])]);
