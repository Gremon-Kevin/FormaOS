# Locale data

`tools/gen_locale_data.js` 生成的 POSIX locale 目录（每 locale 一组
`LC_TIME` / `LC_NUMERIC` / `LC_MONETARY` / `LC_CTYPE` / `LC_COLLATE`）。

- 月份/星期/AM-PM/数字分隔符/货币符号来自 Node 内置 ICU 的 CLDR 数据
  （Unicode Terms of Use，宽松许可）。
- 日期时间格式与 yes/no 表达式是 POSIX/CLDR 的常用格式串（见生成脚本）。
- collation 只记录 tailoring 名称；UCA/DUCET 权重表编译进 libsystem
  （`tools/fetch_uca.js` + `tools/gen_collation_tables.py`）。

重新生成：`node tools/gen_locale_data.js`
