// tools/fetch_zsh.js
//
// 拉取固定版本的 zsh 源码到 third_party/zsh/（供 tools/build_zsh.js 交叉编译）。
//
// 用法：
//   node tools/fetch_zsh.js            # 下载 + 解压 + 生成清单
//   node tools/fetch_zsh.js --check    # 离线校验哈希
//
// 许可：zsh 使用 MIT 风格的 LICENCE（非 GPL；tarball 里的 GPL/ 目录不属于
// zsh 本体，不在此白名单内）。

'use strict';
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const { spawnSync } = require('child_process');

const ROOT = path.join(__dirname, '..');
const OUT = path.join(ROOT, 'third_party', 'zsh');
const VERSION = process.env.FORMA_ZSH_VERSION || '5.9.2';
const URL = `https://www.zsh.org/pub/zsh-${VERSION}.tar.xz`;
const SHA256 = process.env.FORMA_ZSH_SHA256
  || '36fa734374b44783582cec09bcd67822e2f992c779ec1624ab5596df078d2f81';

const sha256 = buf => crypto.createHash('sha256').update(buf).digest('hex');

function manifestPath() { return path.join(OUT, 'MANIFEST.sha256'); }

function listFiles(dir, base = dir, out = []) {
  for (const name of fs.readdirSync(dir).sort()) {
    const p = path.join(dir, name);
    const st = fs.lstatSync(p);
    if (st.isDirectory()) listFiles(p, base, out);
    else if (st.isFile()) out.push(path.relative(base, p).split(path.sep).join('/'));
  }
  return out;
}

function checkOnly() {
  const mp = manifestPath();
  if (!fs.existsSync(mp)) throw new Error('missing MANIFEST.sha256; run without --check first');
  let bad = 0;
  for (const line of fs.readFileSync(mp, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    const m = line.match(/^([0-9a-f]{64}) {2}(.+)$/);
    const file = path.join(OUT, m[2]);
    if (!fs.existsSync(file)) { console.error(`missing ${m[2]}`); bad++; continue; }
    if (sha256(fs.readFileSync(file)) !== m[1]) { console.error(`hash mismatch ${m[2]}`); bad++; }
  }
  console.log(`zsh: manifest ${bad ? 'FAILED' : 'OK'} (${VERSION})`);
  if (bad) process.exit(1);
}

async function download(url) {
  const res = await fetch(url, { headers: { 'User-Agent': 'forma-build' } });
  if (!res.ok) throw new Error(`HTTP ${res.status} ${url}`);
  return Buffer.from(await res.arrayBuffer());
}

async function main() {
  if (process.argv.includes('--check')) return checkOnly();
  fs.mkdirSync(OUT, { recursive: true });

  const tarball = path.join(OUT, `zsh-${VERSION}.tar.xz`);
  if (!fs.existsSync(tarball) || sha256(fs.readFileSync(tarball)) !== SHA256) {
    console.log(`downloading ${URL} ...`);
    fs.writeFileSync(tarball, await download(URL));
  }
  const got = sha256(fs.readFileSync(tarball));
  if (got !== SHA256) throw new Error(`sha256 mismatch: ${got} != ${SHA256}`);

  const stage = path.join(OUT, `.stage-${process.pid}`);
  fs.rmSync(stage, { recursive: true, force: true });
  fs.mkdirSync(stage, { recursive: true });
  const r = spawnSync('tar', ['-xJf', tarball, '-C', stage], { stdio: 'inherit' });
  if (r.status !== 0) throw new Error('tar extraction failed');
  const src = path.join(stage, `zsh-${VERSION}`);

  // 整包解压（不含 .git 之类）；保留 LICENCE 与 Src 全量，便于重新配置。
  for (const name of fs.readdirSync(src)) {
    if (name === 'GPL') continue; // 独立的 GPL 子项目，不是 zsh 本体
    fs.rmSync(path.join(OUT, name), { recursive: true, force: true });
    fs.renameSync(path.join(src, name), path.join(OUT, name));
  }
  fs.rmSync(stage, { recursive: true, force: true });

  const rows = listFiles(OUT).filter(p => !p.startsWith('MANIFEST.sha256') && p !== `zsh-${VERSION}.tar.xz`);
  fs.writeFileSync(manifestPath(), rows
    .map(p => `${sha256(fs.readFileSync(path.join(OUT, p)))}  ${p}`)
    .join('\n') + '\n');
  fs.writeFileSync(path.join(OUT, 'REVISION'), [
    `repo: https://www.zsh.org/pub/`,
    `ref: zsh-${VERSION}`,
    `files: ${rows.length}`,
    `license: MIT-style (see LICENCE)`,
    `fetched: ${new Date().toISOString().slice(0, 10)}`,
    '',
  ].join('\n'));
  console.log(`zsh: ${rows.length} files -> third_party/zsh (${VERSION})`);
}

main().catch(err => { console.error(err.message || err); process.exit(1); });
