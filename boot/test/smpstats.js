// smpstats.js — 汇总 smpdaemon.js 的 JSONL，按臂给出通过率/崩溃率。
//   用法：node boot/test/smpstats.js [jsonl路径]
const fs = require('fs');
const path = require('path');

const file = process.argv[2] || path.join(__dirname, '_smpdaemon.jsonl');
if (!fs.existsSync(file)) {
    console.log(`no data: ${file}`);
    process.exit(0);
}
const recs = fs.readFileSync(file, 'utf8').split(/\r?\n/).filter(Boolean).map(l => JSON.parse(l));
const byArm = new Map();
for (const r of recs) {
    const k = `${r.arm}/smp${r.smp}/${r.case}`;
    if (!byArm.has(k)) byArm.set(k, { n: 0, pass: 0, fault: 0, exc: 0, secs: 0 });
    const a = byArm.get(k);
    a.n++; a.pass += r.pass ? 1 : 0; a.fault += r.fault ? 1 : 0; a.exc += r.exc ? 1 : 0; a.secs += r.secs;
}
for (const [k, a] of byArm) {
    const pct = (x) => `${((x / a.n) * 100).toFixed(0)}%`;
    console.log(`${k.padEnd(24)} n=${String(a.n).padStart(2)}  pass=${a.pass} (${pct(a.pass)})  ` +
        `fault=${a.fault} (${pct(a.fault)})  exc=${a.exc} (${pct(a.exc)})  avg=${Math.round(a.secs / a.n)}s`);
}
// 最近 10 条，便于看趋势
const tail = recs.slice(-10).map(r => `${r.arm}:${r.pass ? 'PASS' : r.fault ? 'FAULT' : r.exc ? 'EXC' : 'stall'}/${r.secs}s`);
console.log('recent: ' + tail.join(' '));
