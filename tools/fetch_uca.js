// tools/fetch_uca.js
//
// 拉取固定版本的 UCA Default Unicode Collation Element Table (DUCET)，
// 供 tools/gen_collation_tables.py 生成 libsystem 的排序权重表。
//
// 用法：
//   node tools/fetch_uca.js            # 下载 + 生成清单
//   node tools/fetch_uca.js --check    # 离线校验哈希
//
// 许可：Unicode Terms of Use（宽松，允许再分发；见文件头版权声明与
// THIRD_PARTY_NOTICES.md）。选 DUCET 而不是 CLDR 的 allkeys_CLDR 是因为
// unicode.org 可稳定下载；两者对拉丁/西里尔等字母的排序一致。

'use strict';
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const ROOT = path.join(__dirname, '..');
const OUT = path.join(ROOT, 'third_party', 'uca');
const VERSION = process.env.FORMA_UCA_VERSION || '16.0.0';
const URL = `https://www.unicode.org/Public/UCA/${VERSION}/allkeys.txt`;
const SHA256 = process.env.FORMA_UCA_SHA256
  || '7b47769f4a95615ada83b6812dea1d2a76d74580b1e4d7af48d383eb902017f0';

const sha256 = buf => crypto.createHash('sha256').update(buf).digest('hex');

function checkOnly() {
  const manifest = path.join(OUT, 'MANIFEST.sha256');
  if (!fs.existsSync(manifest)) throw new Error('missing MANIFEST.sha256; run without --check first');
  let bad = 0;
  for (const line of fs.readFileSync(manifest, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    const m = line.match(/^([0-9a-f]{64}) {2}(.+)$/);
    const file = path.join(OUT, m[2]);
    if (!fs.existsSync(file)) { console.error(`missing ${m[2]}`); bad++; continue; }
    if (sha256(fs.readFileSync(file)) !== m[1]) { console.error(`hash mismatch ${m[2]}`); bad++; }
  }
  console.log(`uca: manifest ${bad ? 'FAILED' : 'OK'} (${VERSION})`);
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
  const file = path.join(OUT, 'allkeys.txt');
  if (!fs.existsSync(file) || sha256(fs.readFileSync(file)) !== SHA256) {
    console.log(`downloading ${URL} ...`);
    fs.writeFileSync(file, await download(URL));
  }
  const got = sha256(fs.readFileSync(file));
  if (got !== SHA256) throw new Error(`sha256 mismatch: ${got} != ${SHA256}`);
  fs.writeFileSync(path.join(OUT, 'MANIFEST.sha256'), `${got}  allkeys.txt\n`);
  fs.writeFileSync(path.join(OUT, 'REVISION'), [
    `repo: https://www.unicode.org/Public/UCA/`,
    `ref: ${VERSION}`,
    'files: 1',
    'license: Unicode Terms of Use (permissive)',
    `fetched: ${new Date().toISOString().slice(0, 10)}`,
    '',
  ].join('\n'));
  console.log(`uca: allkeys.txt -> third_party/uca (${VERSION})`);
}

main().catch(err => { console.error(err.message || err); process.exit(1); });
