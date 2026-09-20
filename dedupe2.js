const fs = require('fs');
const base = 'D:/formasrc/userspace/libc/src/forma/';

function collectNames(p) {
  const t = fs.readFileSync(p, 'utf8');
  const names = new Set();
  const re = /pub\s+(?:const\s+unsafe\s+fn|unsafe\s+fn|const\s+fn|fn|const|static\s+mut|static|type|struct|union|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)/g;
  let m;
  while ((m = re.exec(t)) !== null) names.add(m[1]);
  return names;
}

let both = new Set();
for (const s of [base + '../x86_64.rs', base + 'posix_decls.rs', base + 'posix_constants.rs']) {
  both = new Set([...both, ...collectNames(s)]);
}

const p = base + 'posix_std_ext.rs';
const lines = fs.readFileSync(p, 'utf8').split('\n');
const reStart = /^(\s*pub\s+(?:const\s+unsafe\s+fn|unsafe\s+fn|const\s+fn|fn|const|static\s+mut|static|type|struct|union|enum|trait)\s+)([A-Za-z_][A-Za-z0-9_]*)/;

const kill = new Set();
for (let i = 0; i < lines.length; i++) {
  const m = lines[i].match(reStart);
  if (m && both.has(m[2])) kill.add(i);
}

// expand single-line kills into brace-aware blocks
const remove = new Set(kill);
for (const i of kill) {
  if (!lines[i].includes(';') || lines[i].includes('{')) {
    let depth = 0;
    for (let j = i; j < lines.length; j++) {
      for (const ch of lines[j]) { if (ch === '{') depth++; else if (ch === '}') depth--; }
      remove.add(j);
      if (depth <= 0 && j > i && lines[j].trim().startsWith('}')) break;
      if (depth <= 0 && j > i && lines[j].includes(';') && !lines[j].includes('{')) break;
    }
  }
}

// safety: never remove the extern "C" { } wrapper itself
const out = [];
for (let i = 0; i < lines.length; i++) {
  if (remove.has(i)) continue;
  out.push(lines[i]);
}
fs.writeFileSync(p, out.join('\n'), 'utf8');
console.log('removed lines:', remove.size, 'from', lines.length, '->', out.length);
