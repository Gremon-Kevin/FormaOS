// tools/gen_locale_data.js
//
// 生成镜像内的 locale 数据：assets/locale/<name>/LC_{CTYPE,NUMERIC,TIME,
// MONETARY,COLLATE}。运行时由 libsystem 从 /System/share/locale 读取
// （VFS 同时把 /usr/share/locale 映射到这里）。
//
// 数据来源：
//   * 月份/星期/AM-PM/数字分隔符/货币符号与小数位：Node 内置 ICU（CLDR）
//     的 Intl 输出 —— CLDR 使用 Unicode Terms of Use（宽松许可）。
//   * 日期/时间格式（%x、%X、%c）与 yes/no 表达式：按 POSIX/CLDR 的常用
//     写法固定在本文件里（这些是格式串，不是受版权保护的数据）。
//
// 用法：
//   node tools/gen_locale_data.js          # 重新生成 assets/locale
//   node tools/gen_locale_data.js --check  # 只校验目录存在
//
// 生成结果是提交进仓库的（不在构建时调用），保证镜像内容可重复。

'use strict';
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const OUT = path.join(ROOT, 'assets', 'locale');

// locale 目录名 = POSIX locale 名（带 UTF-8 codeset）。
const LOCALES = [
  'en_US', 'en_GB', 'de_DE', 'fr_FR', 'es_ES', 'sv_SE', 'da_DK', 'nb_NO',
  'ru_RU', 'pt_BR', 'ja_JP', 'zh_CN', 'zh_TW', 'ko_KR',
];

const CURRENCY = {
  en_US: 'USD', en_GB: 'GBP', de_DE: 'EUR', fr_FR: 'EUR', es_ES: 'EUR',
  sv_SE: 'SEK', da_DK: 'DKK', nb_NO: 'NOK', ru_RU: 'RUB', pt_BR: 'BRL',
  ja_JP: 'JPY', zh_CN: 'CNY', zh_TW: 'TWD', ko_KR: 'KRW',
};

// POSIX strftime 格式（CLDR 的 yMd/Hms 约定）。
const FORMATS = {
  en_US: { d_fmt: '%m/%d/%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %r %Z', date_fmt: '%a %d %b %Y %r %Z' },
  en_GB: { d_fmt: '%d/%m/%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  de_DE: { d_fmt: '%d.%m.%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  fr_FR: { d_fmt: '%d/%m/%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  es_ES: { d_fmt: '%d/%m/%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  sv_SE: { d_fmt: '%Y-%m-%d', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  da_DK: { d_fmt: '%d.%m.%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  nb_NO: { d_fmt: '%d.%m.%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  ru_RU: { d_fmt: '%d.%m.%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  pt_BR: { d_fmt: '%d/%m/%Y', t_fmt: '%H:%M:%S', t_fmt_ampm: '%I:%M:%S %p',
    d_t_fmt: '%a %d %b %Y %H:%M:%S %Z', date_fmt: '%a %d %b %Y %H:%M:%S %Z' },
  ja_JP: { d_fmt: '%Y年%m月%d日', t_fmt: '%H:%M:%S', t_fmt_ampm: '',
    d_t_fmt: '%Y年%m月%d日 %H時%M分%S秒', date_fmt: '%Y年%m月%d日 %H時%M分%S秒 %Z' },
  zh_CN: { d_fmt: '%Y年%m月%d日', t_fmt: '%H:%M:%S', t_fmt_ampm: '',
    d_t_fmt: '%Y年%m月%d日 %H:%M:%S', date_fmt: '%Y年%m月%d日 %H:%M:%S %Z' },
  zh_TW: { d_fmt: '%Y年%m月%d日', t_fmt: '%H:%M:%S', t_fmt_ampm: '',
    d_t_fmt: '%Y年%m月%d日 %H:%M:%S', date_fmt: '%Y年%m月%d日 %H:%M:%S %Z' },
  ko_KR: { d_fmt: '%Y년 %m월 %d일', t_fmt: '%H:%M:%S', t_fmt_ampm: '',
    d_t_fmt: '%Y년 %m월 %d일 %H시 %M분 %S초', date_fmt: '%Y년 %m월 %d일 %H시 %M분 %S초 %Z' },
};

const YESNO = {
  en_US: ['^[yY]', '^[nN]'], en_GB: ['^[yY]', '^[nN]'],
  de_DE: ['^[jJyY]', '^[nN]'], fr_FR: ['^[oO]', '^[nN]'],
  es_ES: ['^[sS]', '^[nN]'], sv_SE: ['^[jJyY]', '^[nN]'],
  da_DK: ['^[jJyY]', '^[nN]'], nb_NO: ['^[jJyY]', '^[nN]'],
  ru_RU: ['^[дД]', '^[нН]'], pt_BR: ['^[sSyY]', '^[nN]'],
  ja_JP: ['^[yY]', '^[nN]'], zh_CN: ['^[yY是]', '^[nN否]'],
  zh_TW: ['^[yY是]', '^[nN否]'], ko_KR: ['^[yY]', '^[nN]'],
};

const TAILORING = {
  sv_SE: 'sv_SE', da_DK: 'da_DK', nb_NO: 'nb_NO', es_ES: 'es_ES',
};

function tag(name) { return name.replace('_', '-'); }

function monthNames(t, style) {
  const fmt = new Intl.DateTimeFormat(t, { month: style, timeZone: 'UTC' });
  return Array.from({ length: 12 }, (_, m) => fmt.format(Date.UTC(2021, m, 15)));
}

function dayNames(t, style) {
  const fmt = new Intl.DateTimeFormat(t, { weekday: style, timeZone: 'UTC' });
  return Array.from({ length: 7 }, (_, d) => fmt.format(Date.UTC(2021, 2, 14 + d)));
}

function dayPeriod(t, hour) {
  const parts = new Intl.DateTimeFormat(t, {
    hour: 'numeric', hour12: true, timeZone: 'UTC',
  }).formatToParts(Date.UTC(2021, 2, 15, hour));
  return parts.filter((p) => p.type === 'dayPeriod').map((p) => p.value)[0] || '';
}

function numberParts(t) {
  const nf = new Intl.NumberFormat(t);
  const parts = nf.formatToParts(123456789.5);
  const dec = parts.find((p) => p.type === 'decimal');
  const grp = parts.find((p) => p.type === 'group');
  return {
    decimal: dec ? dec.value : '.',
    group: grp ? grp.value : '',
    grouped: Boolean(grp),
  };
}

function currencyParts(t, code) {
  const cf = new Intl.NumberFormat(t, { style: 'currency', currency: code });
  const pos = cf.formatToParts(1234.5);
  const neg = cf.formatToParts(-1234.5);
  const sym = pos.find((p) => p.type === 'currency');
  const sign = neg.find((p) => p.type === 'minusSign');
  const frac = cf.resolvedOptions().maximumFractionDigits;
  const curIndex = pos.findIndex((p) => p.type === 'currency');
  const intIndex = pos.findIndex((p) => p.type === 'integer');
  const precedes = curIndex >= 0 && intIndex >= 0 && curIndex < intIndex;
  // 货币符号与数字之间是否有空白（普通空格 / NBSP / 窄 NBSP）。
  const between = precedes ? pos[curIndex + 1] : pos[curIndex - 1];
  const separated = Boolean(between && between.type === 'literal' && /\s/.test(between.value));
  const negativeSign = sign ? sign.value : '-';
  return {
    symbol: sym ? sym.value : code,
    frac,
    precedes,
    separated,
    negativeSign,
  };
}

function writeFile(dir, name, lines) {
  fs.writeFileSync(path.join(dir, name), lines.join('\n') + '\n');
}

function generate(name) {
  const t = tag(name);
  const dir = path.join(OUT, `${name}.UTF-8`);
  fs.mkdirSync(dir, { recursive: true });

  const mon = monthNames(t, 'long');
  const abmon = monthNames(t, 'short');
  const day = dayNames(t, 'long');
  const abday = dayNames(t, 'short');
  const am = dayPeriod(t, 9);
  const pm = dayPeriod(t, 21);
  const f = FORMATS[name];
  const yesno = YESNO[name];

  writeFile(dir, 'LC_CTYPE', [
    '# generated by tools/gen_locale_data.js',
    'codeset=UTF-8',
    `name=${name}.UTF-8`,
  ]);
  writeFile(dir, 'LC_TIME', [
    '# generated by tools/gen_locale_data.js',
    `day=${day.join('|')}`,
    `abday=${abday.join('|')}`,
    `mon=${mon.join('|')}`,
    `abmon=${abmon.join('|')}`,
    `am=${am}`,
    `pm=${pm}`,
    `d_fmt=${f.d_fmt}`,
    `t_fmt=${f.t_fmt}`,
    `t_fmt_ampm=${f.t_fmt_ampm}`,
    `d_t_fmt=${f.d_t_fmt}`,
    `date_fmt=${f.date_fmt}`,
    `yesexpr=${yesno[0]}`,
    `noexpr=${yesno[1]}`,
  ]);

  const n = numberParts(t);
  writeFile(dir, 'LC_NUMERIC', [
    '# generated by tools/gen_locale_data.js',
    `decimal_point=${n.decimal}`,
    `thousands_sep=${n.group}`,
    'grouping=3,3',
  ]);

  const c = currencyParts(t, CURRENCY[name]);
  writeFile(dir, 'LC_MONETARY', [
    '# generated by tools/gen_locale_data.js',
    `int_curr_symbol=${CURRENCY[name]} `,
    `currency_symbol=${c.symbol}`,
    `mon_decimal_point=${n.decimal}`,
    `mon_thousands_sep=${n.group}`,
    'mon_grouping=3,3',
    'positive_sign=',
    `negative_sign=${c.negativeSign}`,
    `int_frac_digits=${c.frac}`,
    `frac_digits=${c.frac}`,
    `p_cs_precedes=${c.precedes ? 1 : 0}`,
    `p_sep_by_space=${c.separated ? 1 : 0}`,
    `n_cs_precedes=${c.precedes ? 1 : 0}`,
    `n_sep_by_space=${c.separated ? 1 : 0}`,
    'p_sign_posn=1',
    'n_sign_posn=1',
  ]);

  writeFile(dir, 'LC_COLLATE', [
    '# generated by tools/gen_locale_data.js',
    `tailoring=${TAILORING[name] || 'root'}`,
  ]);
}

function main() {
  if (process.argv.includes('--check')) {
    let bad = 0;
    for (const name of LOCALES) {
      const dir = path.join(OUT, `${name}.UTF-8`);
      if (!fs.existsSync(dir)) { console.error(`missing ${dir}`); bad++; }
    }
    if (bad) process.exit(1);
    console.log(`locale: ${LOCALES.length} locales OK`);
    return;
  }
  fs.mkdirSync(OUT, { recursive: true });
  for (const name of LOCALES) generate(name);
  fs.writeFileSync(path.join(OUT, 'README.md'), [
    '# Locale data',
    '',
    '`tools/gen_locale_data.js` 生成的 POSIX locale 目录（每 locale 一组',
    '`LC_TIME` / `LC_NUMERIC` / `LC_MONETARY` / `LC_CTYPE` / `LC_COLLATE`）。',
    '',
    '- 月份/星期/AM-PM/数字分隔符/货币符号来自 Node 内置 ICU 的 CLDR 数据',
    '  （Unicode Terms of Use，宽松许可）。',
    '- 日期时间格式与 yes/no 表达式是 POSIX/CLDR 的常用格式串（见生成脚本）。',
    '- collation 只记录 tailoring 名称；UCA/DUCET 权重表编译进 libsystem',
    '  （`tools/fetch_uca.js` + `tools/gen_collation_tables.py`）。',
    '',
    '重新生成：`node tools/gen_locale_data.js`',
    '',
  ].join('\n'));
  console.log(`locale: ${LOCALES.length} locales -> ${path.relative(ROOT, OUT)}`);
}

main();
