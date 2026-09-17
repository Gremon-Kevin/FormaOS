// Read-only ELF64 probe for liblargesymbols.so (diagnostic; not part of build).
const fs = require('fs');
const p = process.argv[2];
const b = fs.readFileSync(p);
const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
const u32 = (o) => dv.getUint32(o, true);
const u64 = (o) => dv.getBigUint64(o, true);
const i64 = (o) => dv.getBigInt64(o, true);
const u16 = (o) => dv.getUint16(o, true);
const s = (o, n) => {
  let e = o;
  while (e < b.length && b[e] !== 0) e++;
  return b.toString('latin1', o, e);
};
const ehdr = {
  class: b[4],
  phoff: Number(u64(0x20)),
  shoff: Number(u64(0x28)),
  phentsize: u16(0x36),
  phnum: u16(0x38),
  shentsize: u16(0x3a),
  shnum: u16(0x3c),
  shstrndx: u16(0x3e),
};
console.log('class:', ehdr.class === 2 ? 'ELF64' : 'ELF32', 'phnum:', ehdr.phnum, 'shnum:', ehdr.shnum);
// Program headers -> find PT_DYNAMIC (2)
let dynamicOff = 0, dynamicSize = 0;
for (let i = 0; i < ehdr.phnum; i++) {
  const o = ehdr.phoff + i * ehdr.phentsize;
  const type = u32(o);
  if (type === 2) { dynamicOff = Number(u64(o + 8)); dynamicSize = Number(u64(o + 0x20)); }
  if (type === 1) {
    console.log('PT_LOAD off=0x' + Number(u64(o+8)).toString(16), 'vaddr=0x' + Number(u64(o+0x10)).toString(16), 'memsz=0x' + Number(u64(o+0x28)).toString(16));
  }
}
console.log('PT_DYNAMIC off=0x' + dynamicOff.toString(16), 'size=0x' + dynamicSize.toString(16));
// Walk dynamic entries
const DT = { NULL:0, NEEDED:1, HASH:4, STRTAB:5, SYMTAB:6, STRSZ:10, SYMENT:11, SONAME:14, RELA:7, RELASZ:8, RELAENT:9, GNU_HASH:0x6ffffef5, VERSYM:0x6ffffff0, VERNEED:0x6ffffffe, VERNEEDNUM:0x6fffffff, VERDEF:0x6ffffffc, VERDEFNUM:0x6ffffffd, RELR:0x23, RELRSZ:0x24, RELRENT:0x25 };
let d = {};
for (let i = 0; i < dynamicSize / 16; i++) {
  const o = dynamicOff + i * 16;
  const tag = Number(i64(o));
  const val = Number(u64(o + 8));
  if (tag === 0) break;
  d[tag] = val;
}
console.log('SYMTAB off=0x' + (d[DT.SYMTAB]||0).toString(16), 'STRTAB off=0x' + (d[DT.STRTAB]||0).toString(16), 'STRSZ', d[DT.STRSZ], 'SYMENT', d[DT.SYMENT]);
console.log('HASH off=0x' + (d[DT.HASH]||0).toString(16), 'GNU_HASH off=0x' + (d[DT.GNU_HASH]||0).toString(16), 'VERDEFNUM', d[DT.VERDEFNUM], 'VERNEEDNUM', d[DT.VERNEEDNUM]);
const symtab = d[DT.SYMTAB];
const strtab = d[DT.STRTAB];
const symsz = d[DT.SYMENT] || 24;
if (d[DT.GNU_HASH]) {
  const g = d[DT.GNU_HASH];
  const buckets = u32(g);
  const first = u32(g + 4);
  const bloom = u32(g + 8);
  const shift = u32(g + 12);
  console.log('GNU_HASH buckets=' + buckets, 'first=' + first, 'bloom_words=' + bloom, 'shift=' + shift);
  const bucketTable = g + 16 + bloom * 8;
  let max = 0;
  for (let i = 0; i < buckets; i++) { const v = u32(bucketTable + i * 4); if (v > max) max = v; }
  console.log('max bucket value=' + max);
}
if (d[DT.HASH]) {
  const h = d[DT.HASH];
  console.log('SYSV HASH nbucket=' + u32(h), 'nchain=' + u32(h + 4));
}
// dynsym count via chain walk (gnu) else nchain (sysv)
let n = 0;
if (d[DT.GNU_HASH]) {
  const g = d[DT.GNU_HASH];
  const buckets = u32(g); const first = u32(g + 4); const bloom = u32(g + 8);
  const bucketTable = g + 16 + bloom * 8;
  const chainTable = bucketTable + buckets * 4;
  let max = 0;
  for (let i = 0; i < buckets; i++) { const v = u32(bucketTable + i * 4); if (v > max) max = v; }
  let sym = max;
  for (;;) {
    const c = u32(chainTable + (sym - first) * 4);
    if (c & 1) { n = sym + 1; break; }
    sym++;
  }
} else if (d[DT.HASH]) {
  n = u32(d[DT.HASH] + 4);
}
console.log('dynsym count ≈ ' + n);
// Read last few symbols
const Sym = 24;
for (let k = 0; k < 3; k++) {
  const idx = n - 1 - k;
  const o = symtab + idx * Sym;
  const nameOff = u32(o);
  const name = s(strtab + nameOff, 64);
  console.log('sym[' + idx + '] name="' + name + '" value=0x' + Number(u64(o + 8)).toString(16) + ' info=0x' + b[o + 12].toString(16) + ' shndx=' + u16(o + 14));
}
// Search target symbol by linear scan of names (fast enough for 70k)
let found = -1;
for (let i = 0; i < n; i++) {
  const o = symtab + i * Sym;
  const name = s(strtab + u32(o), 64);
  if (name === 'large_symbol_69999') { found = i; break; }
}
console.log('large_symbol_69999 at index ' + found);
