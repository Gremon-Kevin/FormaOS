const fs = require('fs');

function collectNames(p) {
  const t = fs.readFileSync(p, 'utf8');
  const names = new Set();
  const re = /pub\s+(?:const\s+unsafe\s+fn|unsafe\s+fn|const\s+fn|fn|const|static\s+mut|static|type|struct|union|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)/g;
  let m;
  while ((m = re.exec(t)) !== null) names.add(m[1]);
  return names;
}

const base = 'D:/formasrc/userspace/libc/src/forma/';
const sets = [base + '../x86_64.rs', base + 'posix_decls.rs', base + 'posix_constants.rs'];
let both = new Set();
for (const s of sets) {
  const n = collectNames(s);
  console.log(s.split('/').pop(), n.size);
  both = new Set([...both, ...n]);
}
console.log('union size:', both.size);

const p = base + 'posix_std_ext.rs';
const t = fs.readFileSync(p, 'utf8');
const lines = t.split('\n');
// find top-level / extern-block pub items by scanning each line for "pub ... NAME"
const reStart = /^\s*pub\s+(?:const\s+unsafe\s+fn|unsafe\s+fn|const\s+fn|fn|const|static\s+mut|static|type|struct|union|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)/;
const removeNames = new Set();
for (let i = 0; i < lines.length; i++) {
  const m = lines[i].match(reStart);
  if (m && both.has(m[1])) removeNames.add(m[1]);
}
console.log('to remove:', removeNames.size, [...removeNames].slice(0, 40).join(', '));

// Remove whole items (brace-aware) whose name is in removeNames.
const items = [];
let i = 0;
while (i < lines.length) {
  const m = lines[i].match(reStart);
  if (m) {
    const start = i;
    let depth = 0;
    let j = i;
    let closed = false;
    for (; j < lines.length; j++) {
      const line = lines[j];
      // count braces on this line
      for (const ch of line) { if (ch === '{') depth++; else if (ch === '}') depth--; }
      if (depth <= 0 && j > start) {
        if (line.trim().startsWith('}') || line.includes(';')) { closed = true; break; }
      }
    }
    items.push({ name: m[1], start, end: j, removed: removeNames.has(m[1]) });
    i = j + 1;
  } else {
    i++;
  }
}
console.log('items:', items.length, 'removed:', items.filter(x => x.removed).length);

const out = [];
for (let n = 0; n < lines.length; n++) {
  const it = items.find(x => x.start === n);
  if (it) {
    if (!it.removed) { out.push(...lines.slice(it.start, it.end + 1)); out.push(''); }
    n = it.end;
  } else {
    out.push(lines[n]);
  }
}
fs.writeFileSync(p, out.join('\n'), 'utf8');
console.log('written lines:', out.length);
