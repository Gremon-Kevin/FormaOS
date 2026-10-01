import json
import shutil

shutil.rmtree('userspace/keybdmgr', ignore_errors=True)
print('dir removed')

p = 'userspace/Cargo.toml'
s = open(p, encoding='utf-8').read()
s = s.replace('    "keybdmgr",\n', '')
open(p, 'w', encoding='utf-8', newline='\n').write(s)
print('cargo.toml cleaned')

p = 'boot/image_config.json'
s = open(p, encoding='utf-8').read()
s = s.replace('keybdmgr  /System/bin/keybdmgr   true    -    keyboard\n', '')
open(p, 'w', encoding='utf-8', newline='\n').write(s)
data = json.load(open(p, encoding='utf-8'))

def walk(o):
    if isinstance(o, list):
        return [walk(x) for x in o if not (isinstance(x, dict) and x.get('name') == 'keybdmgr')]
    if isinstance(o, dict):
        return {k: walk(v) for k, v in o.items()}
    return o

data = walk(data)
json.dump(data, open(p, 'w', encoding='utf-8', newline='\n'), indent=2, ensure_ascii=False)
print('image_config cleaned')
