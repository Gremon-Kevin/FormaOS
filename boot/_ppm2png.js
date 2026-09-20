// boot/_ppm2png.js — 最小 P6 ppm → png 转换（node 内置 zlib）
const fs = require('fs');
const zlib = require('zlib');

function crc32(buf) {
  let c = ~0;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xEDB88320 & -(c & 1));
  }
  return (~c) >>> 0;
}
function chunk(type, data) {
  const t = Buffer.from(type, 'ascii');
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length);
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(Buffer.concat([t, data])));
  return Buffer.concat([len, t, data, crc]);
}

function ppm2png(ppmPath, pngPath) {
  const b = fs.readFileSync(ppmPath);
  let off = 3;
  let dim = '';
  while (true) {
    const e = b.indexOf('\n', off);
    const l = b.slice(off, e).toString().trim();
    off = e + 1;
    if (!l.startsWith('#')) { dim = l; break; }
  }
  const [w, h] = dim.split(/\s+/).map(x => parseInt(x, 10));
  off = b.indexOf('\n', off) + 1;
  const data = b.slice(off);
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (w * 3 + 1)] = 0;
    data.copy(raw, y * (w * 3 + 1) + 1, y * w * 3, (y + 1) * w * 3);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; ihdr[9] = 2; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
  const png = Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw, { level: 6 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
  fs.writeFileSync(pngPath, png);
  console.log(`[ppm2png] ${ppmPath} ${w}x${h} -> ${pngPath} (${png.length}B)`);
}
const [, , a, b] = process.argv;
ppm2png(a, b);
