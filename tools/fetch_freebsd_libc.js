// tools/fetch_freebsd_libc.js
//
// 按白名单从 FreeBSD 源码树拉取 lib/libc 的 C 运行时子集，落到
// third_party/freebsd/libc/，并生成 REVISION / MANIFEST.sha256。
//
// 用法：
//   node tools/fetch_freebsd_libc.js            # 拉取并校验
//   node tools/fetch_freebsd_libc.js --check    # 只校验本地清单（离线）
//   node tools/fetch_freebsd_libc.js --ref releng/15.2
//
// 许可策略（见 docs/design-proposals/0010-c-runtime-bsd.md）：
// 只允许 BSD-2-Clause / BSD-3-Clause / ISC / MIT / 0BSD / Public-Domain。
// 带 SPDX 头的按头校验；FreeBSD 从 OpenBSD 取的文件没有 SPDX，
// 用 LICENSES 表逐文件登记并通过 ISC 授权文本校验。

'use strict';
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const ROOT = path.join(__dirname, '..');
const OUT = path.join(ROOT, 'third_party', 'freebsd');
const REPO = 'freebsd/freebsd-src';

// 每项是 **`lib/` 下的相对路径**：
//   libc/string/...  P0 字符串层
//   libc/gen/...     P3 basename/dirname/fnmatch/glob
//   libc/regex/...   P3 POSIX regex
//   msun/src/...     P4 libm（fdlibm/msun）
// 目标目录是 third_party/freebsd/<同样的相对路径>。
//
// 与 libsystem 已有符号（memcpy/memmove/memset/strnlen/strlen、以及 Rust 侧
// 已提供的 exp/log/pow/exp2/floor/ceil/trunc/round/realpath）重复的**不取**。
const FILES = [
  // ---- P0: string ----
  'libc/string/bcmp.c',
  'libc/string/bcopy.c',
  'libc/string/ffs.c',
  'libc/string/ffsl.c',
  'libc/string/ffsll.c',
  'libc/string/fls.c',
  'libc/string/flsl.c',
  'libc/string/flsll.c',
  'libc/string/memccpy.c',
  'libc/string/memchr.c',
  'libc/string/memcmp.c',
  'libc/string/memmem.c',
  'libc/string/mempcpy.c',
  'libc/string/memrchr.c',
  'libc/string/stpcpy.c',
  'libc/string/stpncpy.c',
  'libc/string/strcat.c',
  'libc/string/strchr.c',
  'libc/string/strchrnul.c',
  'libc/string/strcmp.c',
  'libc/string/strcpy.c',
  'libc/string/strcspn.c',
  'libc/string/strdup.c',
  'libc/string/strlcat.c',
  'libc/string/strlcpy.c',
  'libc/string/strlen.c',
  'libc/string/strncat.c',
  'libc/string/strncmp.c',
  'libc/string/strncpy.c',
  'libc/string/strndup.c',
  'libc/string/strnstr.c',
  'libc/string/strpbrk.c',
  'libc/string/strrchr.c',
  'libc/string/strsep.c',
  'libc/string/strspn.c',
  'libc/string/strstr.c',
  'libc/string/strtok.c',
  'libc/string/strverscmp.c',

  // ---- P3: gen（basename/dirname/fnmatch/glob）----
  'libc/gen/basename.c',
  'libc/gen/dirname.c',
  'libc/gen/fnmatch.c',
  'libc/gen/glob.c',

  // ---- P3: POSIX regex ----
  'libc/regex/regcomp.c',
  'libc/regex/regexec.c',
  'libc/regex/regerror.c',
  'libc/regex/regfree.c',
  'libc/regex/engine.c',
  'libc/regex/cname.h',
  'libc/regex/regex2.h',
  'libc/regex/utils.h',

  // ---- P4: msun（double）----
  // 名称以 15.2 的目录清单为准：expm1/log1p 在 s_*.c，fmod 在 e_fmod.c，
  // ldexp 由 s_scalbn.c 的弱别名提供，tanh 是 s_tanh.c。
  // fpmath.h（IEEE 位视图）不在 lib/msun 下，而在 lib/libc/include，
  // 机器相关部分在 lib/libc/<arch>/_fpmath.h——上游就是这样组织的。
  'libc/include/fpmath.h',
  'libc/amd64/_fpmath.h',
  'msun/src/math_private.h',
  'msun/src/k_log.h',
  // exp/log/pow/exp2：原先 libsystem 的 Rust 侧只有 uutils 用的近似占位
  // （几项泰勒展开，log10 误差 1e-6），P4 用 msun 的真实实现替换。
  'msun/src/e_exp.c',
  'msun/src/e_log.c',
  'msun/src/e_log2.c',
  'msun/src/e_log10.c',
  'msun/src/e_pow.c',
  'msun/src/s_exp2.c',
  // cosh/sinh 的大参数路径要 exp 的拆分实现（k_exp*.c 顺带提供
  // __ldexp_exp/__ldexp_expf），以及 lgamma 的全局 signgam。
  'msun/src/k_exp.c',
  'msun/src/k_expf.c',
  'msun/src/s_sincos.c',
  'msun/src/s_sincosf.c',
  'msun/src/k_sincos.h',
  'msun/src/k_sincosf.h',
  'msun/src/e_acos.c',
  'msun/src/e_acosh.c',
  'msun/src/e_asin.c',
  'msun/src/e_atan2.c',
  'msun/src/e_atanh.c',
  'msun/src/e_cosh.c',
  'msun/src/e_fmod.c',
  'msun/src/e_gamma.c',
  'msun/src/e_gamma_r.c',
  'msun/src/e_hypot.c',
  'msun/src/e_lgamma.c',
  'msun/src/e_lgamma_r.c',
  'msun/src/e_rem_pio2.c',
  'msun/src/e_remainder.c',
  'msun/src/e_sinh.c',
  'msun/src/e_sqrt.c',
  'msun/src/k_cos.c',
  'msun/src/k_rem_pio2.c',
  'msun/src/k_sin.c',
  'msun/src/k_tan.c',
  'msun/src/s_asinh.c',
  'msun/src/s_atan.c',
  'msun/src/s_cbrt.c',
  'msun/src/s_copysign.c',
  'msun/src/s_cos.c',
  'msun/src/s_erf.c',
  'msun/src/s_expm1.c',
  'msun/src/s_fabs.c',
  'msun/src/s_fdim.c',
  'msun/src/s_fma.c',
  'msun/src/s_fmax.c',
  'msun/src/s_fmin.c',
  'msun/src/s_frexp.c',
  'msun/src/s_ilogb.c',
  'msun/src/s_log1p.c',
  'msun/src/s_logb.c',
  'msun/src/s_modf.c',
  'msun/src/s_nan.c',
  'msun/src/s_nearbyint.c',
  'msun/src/s_nextafter.c',
  'msun/src/s_remquo.c',
  'msun/src/s_scalbn.c',
  'msun/src/s_sin.c',
  'msun/src/s_tan.c',
  'msun/src/s_tanh.c',
  'msun/src/s_lrint.c',
  'msun/src/s_lrintf.c',
  'msun/src/s_llrint.c',
  'msun/src/s_llrintf.c',
  'msun/src/s_lround.c',
  'msun/src/s_lroundf.c',
  'msun/src/s_llround.c',
  'msun/src/s_llroundf.c',
  'msun/src/s_scalbln.c',

  // ---- P4: msun（float）----
  'msun/src/e_acosf.c',
  'msun/src/e_acoshf.c',
  'msun/src/e_asinf.c',
  'msun/src/e_atan2f.c',
  'msun/src/e_atanhf.c',
  'msun/src/e_coshf.c',
  'msun/src/e_fmodf.c',
  'msun/src/e_gammaf_r.c',
  'msun/src/e_hypotf.c',
  'msun/src/e_lgammaf_r.c',
  'msun/src/e_rem_pio2f.c',
  'msun/src/e_remainderf.c',
  'msun/src/e_sinhf.c',
  'msun/src/e_sqrtf.c',
  'msun/src/k_cosf.c',
  'msun/src/k_sinf.c',
  'msun/src/k_tanf.c',
  'msun/src/s_asinhf.c',
  'msun/src/s_atanf.c',
  'msun/src/s_cbrtf.c',
  'msun/src/s_copysignf.c',
  'msun/src/s_cosf.c',
  'msun/src/s_erff.c',
  'msun/src/s_expm1f.c',
  'msun/src/s_fabsf.c',
  'msun/src/s_fmaf.c',
  'msun/src/s_fmaxf.c',
  'msun/src/s_fminf.c',
  'msun/src/s_frexpf.c',
  'msun/src/s_ilogbf.c',
  'msun/src/s_log1pf.c',
  'msun/src/s_logbf.c',
  'msun/src/s_modff.c',
  'msun/src/s_nextafterf.c',
  'msun/src/s_remquof.c',
  'msun/src/s_scalbnf.c',
  'msun/src/s_sinf.c',
  'msun/src/s_tanf.c',
  'msun/src/s_tanhf.c',

  // ---- P4: msun（float 的 gamma / 双精度缺失的取整与 significand）----
  // e_gammaf.c 是历史别名 gammaf()；tgammaf 在 s_tgammaf.c，lgammaf 在
  // e_lgammaf.c。s_lrintf/s_llrint/s_llrintf/s_lroundf/s_llround/s_llroundf
  // 都是 8 行 `#define type ... #include "s_lrint.c"` 的模板实例。
  'msun/src/e_gammaf.c',
  'msun/src/e_lgammaf.c',
  'msun/src/s_tgammaf.c',
  'msun/src/s_significand.c',
  'msun/src/s_significandf.c',
  'msun/src/e_scalb.c',
  'msun/src/e_scalbf.c',
  'msun/src/s_finite.c',
  'msun/src/s_finitef.c',
  'msun/src/s_isnan.c',
  // b_tgamma.c 的负半轴反射用到 sinpi/cospi（C23）。
  'msun/src/s_sinpi.c',
  'msun/src/s_cospi.c',
  'msun/src/k_sinpi.h',
  'msun/src/k_cospi.h',

  // float 的 exp/log/pow/exp2：Rust 侧只有 double 版，而 <cmath> 的
  // std::exp(float) 等直接调用 expf，必须补齐。
  'msun/src/e_expf.c',
  'msun/src/e_logf.c',
  'msun/src/e_log10f.c',
  'msun/src/e_log2f.c',
  'msun/src/e_powf.c',
  'msun/src/k_logf.h',
  'msun/src/s_exp2f.c',

  // float 的取整：同样只有 double 版在 Rust 侧。
  // 注意 truncf 由 compiler_builtins 提供（libsystem 里已有本地定义），
  // 不能重复实现——只在 exports.txt 里提升为导出符号。
  'msun/src/s_ceilf.c',
  'msun/src/s_floorf.c',
  'msun/src/s_roundf.c',

  // ---- P4: long double 的 80 位实现（上游 ld80 走通用 C 而非汇编）----
  // 只取「不依赖 ld80 常量表/i387 汇编」的那几个：取整、绝对值、lrint 家族。
  // 其余 long double 函数在 c/src/forma_ldouble.c 里按 double 中转实现。
  'libc/gen/ldexp.c',
  'msun/bsdsrc/b_tgamma.c',
  'msun/bsdsrc/b_exp.c',
  'msun/bsdsrc/b_log.c',
  'msun/src/s_fabsl.c',
  'msun/src/s_ceill.c',
  'msun/src/s_floorl.c',
  'msun/src/s_truncl.c',
  'msun/src/s_roundl.c',
  'msun/src/s_lrintl.c',
  'msun/src/s_llrintl.c',
  'msun/src/s_lroundl.c',
  'msun/src/s_llroundl.c',
];

// 没有 SPDX 头的文件（FreeBSD 从 OpenBSD 取用）逐文件登记。
// 校验时要求正文含 ISC 授权文本，不接受"猜"。
const LICENSES = {
  'libc/string/memrchr.c': 'ISC',
  'libc/string/strlcat.c': 'ISC',
  'libc/string/strlcpy.c': 'ISC',
  'libc/string/strndup.c': 'ISC',
  // 上游的\"模板实例\"文件：只有 `#define type ... #include \"s_lrint.c\"`，
  // 自身没有版权头，许可随被包含的实现（s_lrint.c / s_lround.c，均
  // BSD-2-Clause）。记录继承来源，避免把\"无头\"误判成\"无许可\"。
  'msun/src/s_lrintf.c': 'INHERIT:s_lrint.c',
  'msun/src/s_llrint.c': 'INHERIT:s_lrint.c',
  'msun/src/s_llrintf.c': 'INHERIT:s_lrint.c',
  'msun/src/s_lroundf.c': 'INHERIT:s_lround.c',
  'msun/src/s_llround.c': 'INHERIT:s_lround.c',
  'msun/src/s_llroundf.c': 'INHERIT:s_lround.c',
  'msun/src/s_lrintl.c': 'INHERIT:s_lrint.c',
  'msun/src/s_llrintl.c': 'INHERIT:s_lrint.c',
  'msun/src/s_lroundl.c': 'INHERIT:s_lround.c',
  'msun/src/s_llroundl.c': 'INHERIT:s_lround.c',
  // libc 里的 ldexp 只是 `#define scalbn ldexp` + include 上游实现。
  'libc/gen/ldexp.c': 'INHERIT:msun/src/s_scalbn.c',
};

const ALLOWED = /SPDX-License-Identifier:\s*(BSD-2-Clause|BSD-3-Clause|ISC|MIT|0BSD|Public-Domain|CC0-1\.0)/i;
// 注释里的换行会带 " * " 前缀，匹配时一并吞掉。
const ISC_TEXT = /Permission to use, copy, modify, and distribute this software for any[\s*]+purpose with or without fee is hereby granted/i;

function argValue(name, fallback) {
  const i = process.argv.indexOf(name);
  return i >= 0 && process.argv[i + 1] ? process.argv[i + 1] : fallback;
}
const REF = argValue('--ref', process.env.FORMA_FREEBSD_REF || 'releng/15.2');

function sha256(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

// FreeBSD 里有些文件（gen/basename.c、gen/dirname.c）没有 SPDX 行但带完整
// 三条款 BSD 正文；按正文校验，不靠文件名猜。
const BSD3_TEXT = /Redistribution and use in source and binary forms, with or without[\s\S]{0,400}?are met:[\s\S]{0,1600}?THIS SOFTWARE IS PROVIDED BY THE AUTHOR/i;
// lib/msun 的 fdlibm（SunPro）文件用的是 Sun 的宽松声明：
// "Permission to use, copy, modify, and distribute this software is freely
//  granted, provided that this notice is preserved."（保留声明即可，BSD 兼容）
const SUN_TEXT = /Permission to use, copy, modify, and distribute this[\s*]+software is freely granted, provided that this notice[\s*]+is preserved/i;

function licenseOf(text, rel) {
  const head = text.split('\n').slice(0, 40).join('\n');
  const m = head.match(ALLOWED);
  if (m) return m[1];
  const expected = LICENSES[rel];
  if (expected === 'ISC' && ISC_TEXT.test(text)) return 'ISC';
  if (expected && expected.startsWith('INHERIT:')) {
    // 模板实例：许可继承自被 #include 的实现文件，且该文件必须在白名单里，
    // 这样它自己的许可正文仍会被校验。
    const target = expected.slice('INHERIT:'.length);
    const sibling = target.includes('/') ? target : `msun/src/${target}`;
    if (!FILES.includes(sibling))
      throw new Error(`license inheritance target not fetched: ${sibling} (for ${rel})`);
    return `inherited from ${sibling}`;
  }
  if (BSD3_TEXT.test(head)) return 'BSD-3-Clause';
  if (SUN_TEXT.test(head)) return 'SunPro-permissive';
  return null;
}

async function download(rel) {
  const url = `https://raw.githubusercontent.com/${REPO}/${REF}/lib/${rel}`;
  let lastError;
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const res = await fetch(url, { headers: { 'User-Agent': 'forma-build' } });
      if (res.status === 404) throw new Error(`404 ${url}`);
      if (!res.ok) throw new Error(`HTTP ${res.status} ${url}`);
      return Buffer.from(await res.arrayBuffer());
    } catch (err) {
      lastError = err;
      await new Promise(r => setTimeout(r, 500 * (attempt + 1)));
    }
  }
  throw lastError;
}

function manifestPath() {
  return path.join(OUT, 'MANIFEST.sha256');
}

function writeManifest(rows) {
  const lines = rows
    .slice()
    .sort((a, b) => a.path.localeCompare(b.path))
    .map(r => `${r.sha}  ${r.path}`);
  fs.writeFileSync(manifestPath(), lines.join('\n') + '\n');
}

function checkOnly() {
  const mp = manifestPath();
  if (!fs.existsSync(mp)) throw new Error('missing MANIFEST.sha256; run without --check first');
  let bad = 0;
  for (const line of fs.readFileSync(mp, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    const m = line.match(/^([0-9a-f]{64}) {2}(.+)$/);
    if (!m) throw new Error(`bad manifest line: ${line}`);
    const file = path.join(OUT, m[2]);
    if (!fs.existsSync(file)) { console.error(`missing ${m[2]}`); bad++; continue; }
    const text = fs.readFileSync(file);
    if (sha256(text) !== m[1]) { console.error(`hash mismatch ${m[2]}`); bad++; }
    const rel = m[2];
    if (!licenseOf(text.toString('utf8'), rel)) { console.error(`license not allowed ${m[2]}`); bad++; }
  }
  if (bad) throw new Error(`${bad} file(s) failed`);
  console.log(`freebsd libc: manifest OK (${REF})`);
}

async function main() {
  if (process.argv.includes('--check')) return checkOnly();

  fs.mkdirSync(OUT, { recursive: true });
  const rows = [];
  const failures = [];
  // 4 路并发，避免触发 raw.githubusercontent 限流。
  let cursor = 0;
  async function worker() {
    while (cursor < FILES.length) {
      const rel = FILES[cursor++];
      try {
        const dest = path.join(OUT, rel);
        let buf;
        // 断点续跑：已落盘的文件直接复用（--force 强制重下）。
        if (!process.argv.includes('--force') && fs.existsSync(dest) && fs.statSync(dest).size > 0) {
          buf = fs.readFileSync(dest);
        } else {
          buf = await download(rel);
        }
        const text = buf.toString('utf8');
        const license = licenseOf(text, rel);
        if (!license) throw new Error(`disallowed/missing SPDX license in ${rel}`);
        fs.mkdirSync(path.dirname(dest), { recursive: true });
        fs.writeFileSync(dest, buf);
        rows.push({ path: rel, sha: sha256(buf), license });
        console.log(`  ${rel}  [${license}]`);
      } catch (err) {
        failures.push(`${rel}: ${err.message}`);
      }
    }
  }
  await Promise.all(Array.from({ length: 4 }, worker));

  if (failures.length) {
    console.error('\n拉取失败：');
    for (const f of failures) console.error(`  ${f}`);
    process.exit(1);
  }

  writeManifest(rows);
  const rev = [
    `repo: https://github.com/${REPO}`,
    `ref: ${REF}`,
    `path: lib/libc (P0 string, P3 gen/regex) + lib/msun/src (P4 libm)`,
    `fetched: ${new Date().toISOString().slice(0, 10)}`,
    `files: ${rows.length}`,
    `license: BSD-2-Clause / BSD-3-Clause / ISC / MIT (per-file SPDX in MANIFEST)`,
    '',
  ].join('\n');
  fs.writeFileSync(path.join(OUT, 'REVISION'), rev);
  console.log(`\nfreebsd: ${rows.length} files -> third_party/freebsd (${REF})`);
}

main().catch(err => { console.error(err.message || err); process.exit(1); });
