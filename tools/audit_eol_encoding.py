import os, sys

bad = []
mixed = []
crlf_only = []
for root, dirs, files in os.walk('.'):
    dirs[:] = [d for d in dirs if d not in ('.git', 'target', 'userspace', '_backup-third-party-20260922-144950',
                                            '_backup-std-nightly-patched-20260927', 'third_party',
                                            'redoxfs-0.9.1-fixed', 'node_modules', '.claude')]
    for f in files:
        if not f.endswith(('.rs', '.js', '.md', '.toml', '.json')):
            continue
        p = os.path.join(root, f)
        try:
            data = open(p, 'rb').read()
        except Exception:
            continue
        if not data:
            continue
        try:
            data.decode('utf-8')
        except UnicodeDecodeError as e:
            bad.append((p, str(e)[:50]))
            continue
        crlf = data.count(b'\r\n')
        lf = data.count(b'\n') - crlf
        if crlf and lf:
            mixed.append(p)
        elif crlf:
            crlf_only.append(p)

print('=== non-UTF8:', len(bad))
for p, e in bad:
    print(p, '|', e)
print('=== mixed EOL:', len(mixed))
for p in mixed[:20]:
    print(p)
print('=== CRLF-only:', len(crlf_only))
for p in crlf_only[:20]:
    print(p)
