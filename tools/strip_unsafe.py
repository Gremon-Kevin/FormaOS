# 按 rustc unused_unsafe 精确位置移除多余 unsafe 块。
# 用法: python tools/strip_unsafe.py <warn-file>
# warn-file = cargo check 输出,含 "unnecessary `unsafe` block" + "--> file:line:col"
import re, sys, subprocess
from collections import defaultdict

ROOT = '.'
warn = subprocess.run(['rustc', '--version'], capture_output=True)  # noop
text = open(sys.argv[1], encoding='utf-8', errors='replace').read()
spots = re.findall(r'unnecessary `unsafe` block\s*\n\s*--> ([^:\n]+):(\d+):(\d+)', text)
locs = defaultdict(list)
for f, l, c in spots:
    locs[f.replace('\\', '/')].append(int(l))

total = 0
for f, lines in locs.items():
    src = open(f, encoding='utf-8').read().split('\n')
    # 从大到小处理,行号不失效
    for ln in sorted(set(lines), reverse=True):
        i = ln - 1
        if i >= len(src) or 'unsafe' not in src[i]:
            print(f'SKIP {f}:{ln} (no unsafe on line)')
            continue
        # 找 unsafe { 的 { 位置
        m = re.search(r'unsafe\s*\{', src[i])
        if not m:
            print(f'SKIP {f}:{ln} (no unsafe {{ pattern)')
            continue
        # 括号配对(从该行起)
        depth = 0
        end_line = None
        end_col = None
        started = False
        for j in range(i, len(src)):
            for k, ch in enumerate(src[j]):
                if ch == '{':
                    depth += 1
                    started = True
                elif ch == '}':
                    depth -= 1
                    if started and depth == 0:
                        end_line = j
                        end_col = k
                        break
            if end_line is not None:
                break
        if end_line is None:
            print(f'SKIP {f}:{ln} (no matching brace)')
            continue
        indent = src[i][:m.start()]
        inner_open = src[i][m.end():].strip()
        # 单行块: unsafe { X } → X
        if end_line == i:
            inner = src[i][m.end():end_col].strip()
            src[i] = indent + inner
            total += 1
            continue
        # 多行块:去掉首行 unsafe { 前缀,末行 } 之后缀;中间行缩进 -4
        new_inner_first = inner_open
        body = []
        for j in range(i + 1, end_line):
            body.append(src[j][4:] if src[j].startswith('    ') else src[j])
        tail_after = src[end_line][end_col + 1:].strip()
        out = []
        out.append(indent + new_inner_first)
        out.extend(body)
        if tail_after:
            out.append(indent + tail_after)
        src[i:end_line + 1] = out
        total += 1
    open(f, 'w', encoding='utf-8', newline='\n').write('\n'.join(src))
print('removed', total, 'unsafe wrappers')
