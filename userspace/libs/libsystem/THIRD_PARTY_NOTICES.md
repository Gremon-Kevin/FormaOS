# Third-Party Notices — libsystem C 运行时层

`c/` 与 `third_party/freebsd/` 的 C 代码来自 FreeBSD 源码树
`freebsd/freebsd-src` 的白名单子集（`libc/string`、`libc/gen`、`libc/regex`、
`libc/include`、`libc/amd64`、`msun/src`、`msun/bsdsrc`），版本见
`third_party/freebsd/REVISION`（当前 `releng/15.2`），逐文件哈希与许可见
`third_party/freebsd/MANIFEST.sha256`。

## FreeBSD libc / regex / gen（BSD-2-Clause / BSD-3-Clause）

Copyright (c) The FreeBSD Project 及其贡献者。
许可文本保留在每个源文件的 SPDX 头中。

## FreeBSD msun（fdlibm / SunPro 宽松声明）

`lib/msun/src` 与 `lib/msun/bsdsrc` 的多数文件是 Sun Microsystems 的
fdlibm 派生实现，文件头声明：

> Permission to use, copy, modify, and distribute this software is freely
> granted, provided that this notice is preserved.

该声明为 BSD 兼容的宽松许可，允许闭源再分发，只要求保留声明。
`b_tgamma.c`/`b_exp.c`/`b_log.c` 是 BSD-3-Clause；`s_fdim.c`、`s_fma.c`、
`msun/src/s_scalbn.c`（MIT）等逐文件 SPDX 头为准。

注意：`lib/msun/bsdsrc/mathimpl.h` 是 **BSD-4-Clause（含广告条款）**，
本仓库**未包含**该文件；`c/bsdcompat/mathimpl.h` 是按需独立重写的等价接口。

## 模板实例文件（许可继承）

`s_lrintf.c`、`s_llrint.c`、`s_llrintf.c`、`s_lroundf.c`、`s_llround.c`、
`s_llroundf.c`、`s_lrintl.c`、`s_llrintl.c`、`s_lroundl.c`、`s_llroundl.c`、
`libc/gen/ldexp.c` 自身没有版权头（只是 `#define` + `#include` 上游实现），
许可以其包含的实现文件为准，`tools/fetch_freebsd_libc.js` 的 `LICENSES`
表逐项登记了继承目标。

## OpenBSD 来源文件（ISC）

`memrchr.c`、`strlcat.c`、`strlcpy.c`、`strndup.c` 由 FreeBSD 取自 OpenBSD，
无 SPDX 头；ISC 授权文本保留在文件头中，`tools/fetch_freebsd_libc.js`
按登记表校验。

## musl 来源文件（MIT）

`memchr.c`、`memmem.c`、`strchr.c`、`strchrnul.c`、`strstr.c` 由 FreeBSD
取自 musl（Rich Felker 等），文件头带 `SPDX-License-Identifier: MIT`。

## Unicode 数据表（Unicode License）

`userspace/libs/libsystem/c/src/forma_unicode_tables.h` 由
`tools/gen_unicode_tables.py` 从 CPython 的 `unicodedata`（Unicode 16.0）
生成，数据来自 Unicode Character Database。Unicode 数据文件与软件采用
Unicode License（宽松、MIT 风格，要求保留版权与许可声明）；生成头只包含
派生的事实数据（分类范围、大小写映射、East Asian Width 区间），脚本可
重新生成，不包含 UCD 原始文本。

## IANA 时区数据（公有领域）

`assets/zoneinfo/` 是 tzdata 2026b 编译后的 TZif 文件（598 个规范区域，
约 340 KiB），由镜像配置的 `data_dirs` 安装到 `/System/share/zoneinfo`。
tzdata 由 IANA 以公有领域发布，见 `assets/zoneinfo.README.md`。

## llvm-libc（Apache-2.0 WITH LLVM-exception）

`c/src/forma_strto_float.cpp` 直接包含 llvm-libc 的
`src/__support/str_to_float.h`（以及它的 FPBits/BigInt/CPP 依赖），
为 `strtod/strtof/strtold` 提供正确舍入后端。源码位于
`third_party/llvm/libc/`，版本与 libc++ 相同（见
`third_party/llvm/REVISION`），许可为 Apache-2.0 WITH LLVM-exception。
`userspace/libs/libcxx/libc-shim/` 只是对构建期生成头的最小替代
（不启用 float16/float128/fixed-point），不包含上游实现。

## zsh 5.9.2（MIT 风格）

`third_party/zsh/` 是 `https://www.zsh.org/pub/zsh-5.9.2.tar.xz` 的原始
源码（`tools/fetch_zsh.js` 按 sha256 校验并生成逐文件清单），**未做任何
源码改动**；`tools/build_zsh.js` 只用它自带的 `configure`/`make` 交叉编译。
zsh 采用 MIT 风格的 `LICENCE`（见 `third_party/zsh/LICENCE`），tarball 中
的 `GPL/` 子目录不属于 zsh 本体，未纳入 vendor。

## UCA/DUCET 排序权重（Unicode Terms of Use）

`third_party/uca/allkeys.txt` 是 Unicode 16.0.0 的 Default Unicode
Collation Element Table（`tools/fetch_uca.js`，sha256 清单见同目录），
由 `tools/gen_collation_tables.py` 生成
`c/src/forma_collation_tables.h`。Unicode 数据文件采用 Unicode Terms of
Use（宽松，允许再分发与修改）。

## locale 数据（CLDR，Unicode Terms of Use）

`assets/locale/` 下的月份/星期/AM-PM/数字与货币符号由
`tools/gen_locale_data.js` 从 Node 内置 ICU 的 CLDR 数据生成；日期时间
格式与 yes/no 表达式是 POSIX/CLDR 的常用格式串。CLDR 同样采用 Unicode
Terms of Use。镜像安装到 `/System/share/locale`。

## 未包含的许可

本目录不含 GNU libc、Linux 内核或其他 GPL/LGPL 源码。
`c/src/forma_*.c`（除注明移植来源的兼容层）为 FormaOS 自写实现。
