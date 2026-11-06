// 检查 shared/abi 与内核/libc 里的 syscall 号码是否冲突。
const fs = require('fs');
const path = require('path');

const abi = fs.readFileSync('shared/abi/src/lib.rs', 'utf8');
const re = /pub const (SYS_[A-Z0-9_]+)\s*:\s*u32\s*=\s*(\d+)\s*;/g;
const byNum = new Map();
const byName = new Map();
for (const m of abi.matchAll(re)) {
    const name = m[1];
    const num = Number(m[2]);
    if (!byNum.has(num)) byNum.set(num, []);
    byNum.get(num).push(name);
    byName.set(name, num);
}
const dups = [...byNum.entries()].filter(([, names]) => names.length > 1);
console.log('SYS_ consts:', byName.size, 'distinct numbers:', byNum.size);
if (dups.length === 0) console.log('no duplicate numbers');
for (const [num, names] of dups.sort((a, b) => a[0] - b[0])) {
    console.log(`CONFLICT ${num}: ${names.join(', ')}`);
}

// 内核里 match nr 的分支（重复 arm 编译期就报 unreachable，这里看数值范围）
const kern = fs.readFileSync('kernel/src/syscall/syscall.rs', 'utf8');
const arms = [...kern.matchAll(/n if n == abi::(SYS_[A-Z0-9_]+) as u64/g)].map((m) => m[1]);
const armDup = arms.filter((n, i) => arms.indexOf(n) !== i);
console.log('dispatch arms:', arms.length, 'duplicate arms:', [...new Set(armDup)].join(',') || 'none');
const missing = [...byName.keys()].filter((n) => !arms.includes(n));
console.log('consts without a dispatch arm:', missing.length, missing.slice(0, 12).join(','));
