const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');
// 日志落在本文件旁边，跟着仓库走（不写死盘符/用户名）。
const log = path.join(__dirname, 'rustc_calls.log');
const real = process.env.REAL_RUSTC;
const args = process.argv.slice(3); // cargo invokes: wrapper <real-rustc> <args...>
const isStd = args.some(a => a.includes('libstd'));
const want = process.env.WRAP_FILTER;
if (!want || args.some(a => a.includes(want))) {
  const externs = [];
  for (let i = 0; i < args.length - 1; i++) {
    if (args[i] === '--extern') externs.push(args[i + 1].split('=')[0] + '=' + (args[i + 1].split('=')[1] || ''));
  }
  fs.appendFileSync(log, '### ' + (isStd ? 'STD ' : 'CRATE ') + args.join(' ').slice(0, 2600) + '\n');
  fs.appendFileSync(log, '### EXTERNS: ' + externs.join(' | ') + '\n');
}
const r = spawnSync(real, args, { stdio: 'inherit' });
process.exit(r.status === null ? 1 : r.status);
