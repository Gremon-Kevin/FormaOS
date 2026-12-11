// tools/fetch_libcxx.js
//
// 拉取 LLVM libc++ / libc++abi 的固定 tag 子集到 third_party/llvm/。
//
// 用法：
//   node tools/fetch_libcxx.js            # 下载 + 校验 + 生成清单
//   node tools/fetch_libcxx.js --check    # 离线校验哈希
//
// 实现说明：本机 git 直连 github.com 不可用（raw/API 可用），因此用
// tree API 取文件清单，再逐个从 raw.githubusercontent 下载。
//
// 许可：Apache-2.0 WITH LLVM-exception（允许闭源链接，无 copyleft）。

'use strict';
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const ROOT = path.join(__dirname, '..');
const OUT = path.join(ROOT, 'third_party', 'llvm');
const TAG = process.env.FORMA_LLVM_REF || 'llvmorg-21.1.8';
const RAW = 'llvm/llvm-project';

// libc++abi 只取 P5a 需要的核心（异常/RTTI/new/delete/guard/线程退出）。
// 明确排除：
//   cxa_thread_atexit.cpp   —— libsystem 已导出 __cxa_thread_atexit_impl
//   cxa_demangle.cpp        —— 体积大，P5 不提供 __cxa_demangle
//   abort_message.cpp       —— 用我们的 write(2) 实现替换
//   cxa_noexception.cpp     —— 仅 -fno-exceptions 构建使用
const ABI_SRC = [
  'abort_message.h',
  'cxa_demangle.cpp',
  'cxa_aux_runtime.cpp',
  'cxa_default_handlers.cpp',
  'cxa_exception.cpp',
  'cxa_exception.h',
  'cxa_exception_storage.cpp',
  'cxa_guard.cpp',
  'cxa_guard_impl.h',
  'cxa_handlers.cpp',
  'cxa_handlers.h',
  'cxa_personality.cpp',
  'cxa_vector.cpp',
  'cxa_virtual.cpp',
  'fallback_malloc.cpp',
  'fallback_malloc.h',
  'private_typeinfo.cpp',
  'private_typeinfo.h',
  'stdlib_exception.cpp',
  'stdlib_new_delete.cpp',
  'stdlib_stdexcept.cpp',
  'stdlib_typeinfo.cpp',
];

const SPDX = /SPDX-License-Identifier:\s*Apache-2\.0 WITH LLVM-exception/i;

// 三个"初始化声明"头文件只有 1-2 行（`#pragma GCC system_header` + 一个静态
// 对象的声明），上游没有放 SPDX 头；内容不构成可版权表达的独立创作。
const NOSPDX = new Set([
  'libcxx/src/chrono_system_time_init.h',
  'libcxx/src/iostream_init.h',
  'libcxx/src/memory_resource_init_helper.h',
]);

const sha256 = buf => crypto.createHash('sha256').update(buf).digest('hex');

async function get(url, { json = false, attempts = 5 } = {}) {
  let last;
  for (let i = 0; i < attempts; i++) {
    try {
      const res = await fetch(url, { headers: { 'User-Agent': 'forma-build' } });
      if (res.status === 404) throw new Error(`404 ${url}`);
      // 403 也可能是未认证 API 的 rate limit（GitHub 返回 403 + 限流正文）。
      if (res.status === 403 || res.status === 429 || res.status >= 500)
        throw new Error(`HTTP ${res.status} ${url}`);
      if (!res.ok) throw new Error(`HTTP ${res.status} ${url}`);
      return json ? await res.json() : Buffer.from(await res.arrayBuffer());
    } catch (err) {
      last = err;
      await new Promise(r => setTimeout(r, 400 * (i + 1)));
    }
  }
  throw last;
}

function manifestPath() { return path.join(OUT, 'MANIFEST.sha256'); }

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
  console.log(`libc++: manifest ${bad ? 'FAILED' : 'OK'} (${TAG})`);
  if (bad) process.exit(1);
}

async function fetchTree() {
  // recursive tree 在 llvm-project 上会被截断（libcxxabi 排在 libcxx 之后），
  // 因此 libcxx/include 用 tree API，libcxxabi 两个目录用 contents API。
  //
  // 未认证 API 很容易触发 rate limit（403）。已有 MANIFEST.sha256 时退化为
  // “沿用上次清单”，只补下新增文件，避免每次都要重新枚举整个仓库。
  const wantedSet = new Set();
  try {
    const treeUrl = `https://api.github.com/repos/${RAW}/git/trees/${TAG}?recursive=1`;
    const j = await get(treeUrl, { json: true });
    for (const x of j.tree) {
      if (x.type !== 'blob') continue;
      const p = x.path;
      if (!p.startsWith('libcxx/include/') && p !== 'libcxx/LICENSE.TXT') continue;
      // 构建脚本/模块映射不是源码，也不带 SPDX，不取。
      if (p.endsWith('CMakeLists.txt') || p.endsWith('.modulemap') || p.endsWith('.modulemap.in'))
        continue;
      wantedSet.add(p);
    }

    // libc 的 __support 是 charconv 浮点路径的依赖（FPBits/BigInt/str_to_float）。
    // 目录较深，用 contents API 递归遍历；只取源码扩展名。
    async function walkContents(dir) {
      // OSUtil 是 libc 的 syscall/线程 OS 适配层（含目标专有头、部分无 SPDX），
      // charconv 的 __support 依赖不到它，整体跳过。
      if (dir.includes('/__support/OSUtil')) return;
      const entries = await get(`https://api.github.com/repos/${RAW}/contents/${dir}?ref=${TAG}`, { json: true });
      for (const e of entries) {
        if (e.type === 'dir') {
          await walkContents(e.path);
        } else if (/\.(h|cpp|inc|def)$/.test(e.name)) {
          wantedSet.add(e.path);
        }
      }
    }

    for (const dir of [
      'libcxxabi/include',
      'libcxxabi/src',
      'libcxxabi/src/demangle',
      'libcxx/src',
      'libcxx/src/filesystem',
      'libcxx/src/ryu',
      'libcxx/src/include',
      'libcxx/src/include/ryu',
      'libcxx/src/experimental',
      'libcxx/src/pstl',
      'libc/shared',
      'libcxx/src/support/runtime',
      'libunwind/include',
    ]) {
      const url = `https://api.github.com/repos/${RAW}/contents/${dir}?ref=${TAG}`;
      const entries = await get(url, { json: true });
      for (const e of entries) {
        if (e.type !== 'file') continue;
        if (e.name === 'CMakeLists.txt' || e.name.endsWith('.modulemap')) continue;
        // demangle 目录里的脚本/说明文件没有 SPDX，只取源码。
        if (dir.endsWith('/demangle') && !/\.(h|cpp|def)$/.test(e.name)) continue;
        // libc++ 实现源码只取 .cpp/.h（README/CMake/脚本都没有 SPDX）。
        // support/runtime 下的 .ipp 是按异常运行时选择的内联实现，也要。
        if (dir.startsWith('libcxx/src') && !/\.(cpp|h|ipp)$/.test(e.name)) continue;
        const p = `${dir}/${e.name}`;
        if (dir === 'libcxxabi/src' && !ABI_SRC.includes(e.name)) continue;
        wantedSet.add(p);
      }
    }

    for (const dir of ['libc/src/__support', 'libc/hdr']) {
      await walkContents(dir);
    }
  } catch (err) {
    const mp = manifestPath();
    if (!fs.existsSync(mp)) throw err;
    console.warn(`listing API unavailable (${err.message}); reusing ${path.basename(mp)}`);
    for (const line of fs.readFileSync(mp, 'utf8').split('\n')) {
      if (line.trim()) wantedSet.add(line.slice(66));
    }
  }

  // experimental/tzdb 的私有头（time_zone_private.h 等）不在 contents API 的
  // 常规列表里（源码目录下另有 include/ 子目录），显式列出，避免依赖 API。
  for (const p of [
    'libcxx/src/experimental/include/tzdb/time_zone_private.h',
    'libcxx/src/experimental/include/tzdb/tzdb_private.h',
    'libcxx/src/experimental/include/tzdb/tzdb_list_private.h',
    'libcxx/src/experimental/include/tzdb/types_private.h',
  ]) {
    wantedSet.add(p);
  }

  const have = wantedSet;
  const required = [
    'libcxx/include/__config',
    'libcxx/include/vector',
    'libcxx/include/string',
    'libcxxabi/include/cxxabi.h',
    'libcxxabi/src/cxa_exception.cpp',
    'libunwind/include/unwind.h',
    'libcxx/LICENSE.TXT',
  ];
  const missing = required.filter(p => !have.has(p));
  if (missing.length) {
    throw new Error(`listing incomplete: missing ${missing.join(', ')}`);
  }
  return [...wantedSet];
}

async function main() {
  if (process.argv.includes('--check')) return checkOnly();

  const files = await fetchTree();
  console.log(`downloading ${files.length} files from ${RAW}@${TAG} ...`);
  if (process.argv.includes('--force')) fs.rmSync(OUT, { recursive: true, force: true });

  const rows = [];
  const failures = [];
  let cursor = 0;
  async function worker() {
    while (cursor < files.length) {
      const rel = files[cursor++];
      const dest = path.join(OUT, rel);
      try {
        // 断点续跑：上次已完整落盘的文件直接复用（只在整个 fetch 成功后写文件）。
        if (!process.argv.includes('--force') && fs.existsSync(dest) && fs.statSync(dest).size > 0) {
          const buf = fs.readFileSync(dest);
          rows.push({ rel, sha: sha256(buf), size: buf.length });
          continue;
        }
        const buf = await get(`https://raw.githubusercontent.com/${RAW}/${TAG}/${rel}`, { attempts: 8 });
        fs.mkdirSync(path.dirname(dest), { recursive: true });
        fs.writeFileSync(dest, buf);
        rows.push({ rel, sha: sha256(buf), size: buf.length });
      } catch (err) {
        failures.push(`${rel}: ${err.message}`);
      }
    }
  }
  await Promise.all(Array.from({ length: 4 }, worker));

  if (failures.length) {
    console.error(`下载失败 ${failures.length} 个：`);
    for (const f of failures.slice(0, 20)) console.error(`  ${f}`);
    process.exit(1);
  }

  const bad = [];
  for (const r of rows) {
    const text = fs.readFileSync(path.join(OUT, r.rel)).toString('utf8');
    if (r.rel.endsWith('LICENSE.TXT')) continue;
    if (!SPDX.test(text.slice(0, 2000)) && !NOSPDX.has(r.rel)) bad.push(r.rel);
  }
  if (bad.length) {
    console.error('缺少 Apache-2.0 WITH LLVM-exception SPDX 的文件：');
    for (const b of bad.slice(0, 20)) console.error(`  ${b}`);
    process.exit(1);
  }

  rows.sort((a, b) => a.rel.localeCompare(b.rel));
  fs.writeFileSync(manifestPath(), rows.map(r => `${r.sha}  ${r.rel}`).join('\n') + '\n');
  fs.writeFileSync(path.join(OUT, 'REVISION'), [
    `repo: https://github.com/${RAW}`,
    `ref: ${TAG}`,
    `paths: libcxx/{include,src,src/experimental/{,include/tzdb}}, libcxxabi/{include,src(whitelist)}, libc/{src/__support,hdr,shared}, libcxx/LICENSE.TXT`,
    `fetched: ${new Date().toISOString().slice(0, 10)}`,
    `files: ${rows.length}`,
    `license: Apache-2.0 WITH LLVM-exception`,
    '',
  ].join('\n'));
  console.log(`libc++: ${rows.length} files -> third_party/llvm (${TAG})`);
}

main().catch(err => { console.error(err.message || err); process.exit(1); });
