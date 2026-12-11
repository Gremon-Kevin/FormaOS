#!/usr/bin/env python3
"""Generate FormaOS wide-character Unicode tables.

Why generated: the C locale's isw*/tow* tables are data, not code.  We use
Python's `unicodedata` (the Unicode database shipped with CPython) so the
tables are reproducible without vendoring a multi-megabyte UCD text file.

Output: userspace/libs/libsystem/c/src/forma_unicode_tables.h

The data is derived from the Unicode Character Database, which is distributed
under the Unicode License (permissive, MIT-like).  The generated header keeps
a pointer to this script; re-run it when bumping Python's Unicode version.
"""
import sys
import unicodedata
from pathlib import Path

MAX = 0x110000
CAT = [unicodedata.category(chr(cp)) for cp in range(MAX)]


def pred(name):
    if name == "alpha":
        return lambda c: CAT[c][0] == "L"
    if name == "digit":
        return lambda c: CAT[c] == "Nd"
    if name == "alnum":
        return lambda c: CAT[c][0] == "L" or CAT[c] == "Nd"
    if name == "space":
        return lambda c: CAT[c] in ("Zs", "Zl", "Zp") or c in (9, 10, 11, 12, 13)
    if name == "upper":
        return lambda c: CAT[c] == "Lu"
    if name == "lower":
        return lambda c: CAT[c] == "Ll"
    if name == "print":
        return lambda c: CAT[c] not in ("Cc", "Cf", "Cs", "Co", "Cn")
    if name == "graph":
        return lambda c: CAT[c] not in ("Cc", "Cf", "Cs", "Co", "Cn", "Zs", "Zl", "Zp") and c not in (9, 10, 11, 12, 13, 32, 0xA0)
    if name == "punct":
        return lambda c: CAT[c][0] == "P"
    if name == "cntrl":
        return lambda c: CAT[c] == "Cc"
    if name == "blank":
        return lambda c: CAT[c] == "Zs" or c == 9
    raise ValueError(name)


def ranges(name):
    p = pred(name)
    out = []
    start = None
    for c in range(MAX):
        if p(c):
            if start is None:
                start = c
        elif start is not None:
            out.append((start, c - 1))
            start = None
    if start is not None:
        out.append((start, MAX - 1))
    return out


def case_map(kind):
    out = []
    for c in range(MAX):
        ch = chr(c)
        mapped = ch.upper() if kind == "upper" else ch.lower()
        if len(mapped) == 1:
            v = ord(mapped)
            if v != c:
                out.append((c, v))
    return out


def wcwidth_table():
    # 0 = zero width (combining/format), 2 = wide/fullwidth, 1 = narrow,
    # -1 = control/noncharacter.  Only emit the 0 and 2 ranges.
    zero = []
    wide = []
    start0 = start2 = None
    for c in range(MAX):
        cat = CAT[c]
        if cat in ("Mn", "Me", "Cf") or c == 0x200B:
            w = 0
        elif cat in ("Cc", "Cs", "Cn", "Co"):
            w = -1
        elif unicodedata.east_asian_width(chr(c)) in ("W", "F"):
            w = 2
        else:
            w = 1
        if w == 0:
            if start0 is None:
                start0 = c
        elif start0 is not None:
            zero.append((start0, c - 1))
            start0 = None
        if w == 2:
            if start2 is None:
                start2 = c
        elif start2 is not None:
            wide.append((start2, c - 1))
            start2 = None
    if start0 is not None:
        zero.append((start0, MAX - 1))
    if start2 is not None:
        wide.append((start2, MAX - 1))
    return zero, wide


def emit(f, name, rows, typ="struct u_range"):
    f.write(f"static const {typ} u_{name}[] = {{\n")
    for lo, hi in rows:
        f.write(f"\t{{0x{lo:x}u, 0x{hi:x}u}},\n")
    f.write("};\n")
    f.write(f"static const unsigned u_{name}_count = sizeof(u_{name}) / sizeof(u_{name}[0]);\n\n")


def main():
    out = Path(sys.argv[1] if len(sys.argv) > 1 else
               "userspace/libs/libsystem/c/src/forma_unicode_tables.h")
    ver = unicodedata.unidata_version
    with out.open("w", encoding="utf-8", newline="\n") as f:
        f.write("/* 由 tools/gen_unicode_tables.py 生成，勿手改。\n")
        f.write(f" * Unicode {ver}（Python unicodedata {__import__('platform').python_version()}）。\n")
        f.write(" * 数据来自 Unicode Character Database（Unicode License）。 */\n")
        f.write("#ifndef _FORMA_UNICODE_TABLES_H\n#define _FORMA_UNICODE_TABLES_H\n\n")
        f.write("#include <stdint.h>\n\n")
        f.write("struct u_range {\n\tuint32_t lo;\n\tuint32_t hi;\n};\n\n")
        f.write("struct u_case {\n\tuint32_t from;\n\tuint32_t to;\n};\n\n")
        f.write(f'#define FORMA_UNICODE_VERSION "{ver}"\n\n')
        for n in ("alpha", "digit", "alnum", "space", "upper", "lower",
                  "print", "graph", "punct", "cntrl", "blank"):
            emit(f, n, ranges(n))
        for n, rows in (("toupper", case_map("upper")), ("tolower", case_map("lower"))):
            f.write(f"static const struct u_case u_{n}[] = {{\n")
            for a, b in rows:
                f.write(f"\t{{0x{a:x}u, 0x{b:x}u}},\n")
            f.write("};\n")
            f.write(f"static const unsigned u_{n}_count = sizeof(u_{n}) / sizeof(u_{n}[0]);\n\n")
        zero, wide = wcwidth_table()
        emit(f, "width_zero", zero)
        emit(f, "width_wide", wide)
        f.write("#endif /* _FORMA_UNICODE_TABLES_H */\n")
    print(f"wrote {out} (Unicode {ver})")


if __name__ == "__main__":
    main()
