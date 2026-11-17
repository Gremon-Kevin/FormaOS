// termcsi — 光标/滚动区/Alt Screen/字号 的像素级验收。
// termfeat 对这些只验证 write() 成功;这里按固定位置画标记,抓 PPM 校验
// 序列真的改变了光标/内容/网格。
const fs = require('fs');
const path = require('path');
const { Vm, noCrash, sleep, assert } = require('../testlib');

function readPPM(file) {
  const buf = fs.readFileSync(file);
  let i = 0;
  const tok = () => {
    while (i < buf.length && /\s/.test(String.fromCharCode(buf[i]))) i++;
    let s = '';
    while (i < buf.length && !/\s/.test(String.fromCharCode(buf[i]))) s += String.fromCharCode(buf[i++]);
    return s;
  };
  if (tok() !== 'P6') throw new Error('不是 P6 PPM: ' + file);
  const w = parseInt(tok(), 10);
  const h = parseInt(tok(), 10);
  parseInt(tok(), 10);
  i++;
  return { w, h, data: buf.subarray(i) };
}

async function shot(vm, name) {
  const file = path.join(__dirname, '..', name).replace(/\\/g, '/');
  try { fs.unlinkSync(file); } catch {}
  const p = await vm.screendump(name);
  await sleep(300);
  if (!p) throw new Error('screendump 失败: ' + name);
  return p;
}

function brightAt(ppm, x, y) {
  if (x < 0 || y < 0 || x >= ppm.w || y >= ppm.h) return false;
  const o = (y * ppm.w + x) * 3;
  return ppm.data[o] + ppm.data[o + 1] + ppm.data[o + 2] > 360;
}

function countCell(ppm, scale, r, c) {
  const cw = 9 * scale, ch = 17 * scale, margin = 16;
  let n = 0;
  for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
    if (brightAt(ppm, margin + c * cw + x, margin + r * ch + y)) n++;
  }
  return n;
}

// 光标单元:按列统计覆盖行数,返回 (有墨列数, 单列最大覆盖行数)。
function cursorShape(ppm, scale, r, c) {
  const cw = 9 * scale, ch = 17 * scale, margin = 16;
  let cols = 0, maxRows = 0;
  for (let x = 0; x < cw; x++) {
    let n = 0;
    for (let y = 0; y < ch; y++) {
      if (brightAt(ppm, margin + c * cw + x, margin + r * ch + y)) n++;
    }
    if (n > 0) cols++;
    if (n > maxRows) maxRows = n;
  }
  return { cols, maxRows };
}

// 左上角整块 █ 的像素 bbox。
function blockBox(ppm, scale) {
  const margin = 16;
  // 只看块所在的两行,避开第 5 行的阶段标记。
  const sw = 80;
  const sh = 17 * scale * 2;
  let x0 = 1e9, y0 = 1e9, x1 = -1, y1 = -1;
  for (let y = 0; y < sh; y++) for (let x = 0; x < sw; x++) {
    if (!brightAt(ppm, margin + x, margin + y)) continue;
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
  }
  return { w: x1 >= x0 ? x1 - x0 + 1 : 0, h: y1 >= y0 ? y1 - y0 + 1 : 0 };
}

async function waitMarker(vm, mark, needle) {
  for (let i = 0; i < 60; i++) {
    if (vm.serial().slice(mark).includes(needle)) return;
    await sleep(200);
  }
  throw new Error('未等到 ' + needle);
}

module.exports = {
  name: 'termcsi',
  desc: '像素级验收:CSI G/d/E/F/s/u/S/T、DECSTBM、Alt Screen、光标形状、字号',
  async run() {
    const vm = new Vm();
    await vm.start();
    const mark = vm.serial().length;
    await vm.line('termcsi', { wait: false });

    // DSR / DA 回复链路。
    await waitMarker(vm, mark, 'TERMCSI: DSR-OK');
    await waitMarker(vm, mark, 'TERMCSI: DA-OK');

    // --- S(2) 区域上滚:S(20;1) -> (18;1),区域外 O 不动 ---
    await waitMarker(vm, mark, 'TERMCSI: S');
    await sleep(300);
    let ppm = readPPM(await shot(vm, '_dbg_termcsi_s.ppm'));
    assert(countCell(ppm, 2, 17, 0) > 5, 'CSI S: 上滚后 S 不在第 18 行');
    assert(countCell(ppm, 2, 22, 0) > 5, 'CSI S: 区域外 O 被移动');

    // --- 位置类 + T(2) + beam 光标 ---
    await waitMarker(vm, mark, 'TERMCSI: CSI');
    await sleep(300);
    ppm = readPPM(await shot(vm, '_dbg_termcsi.ppm'));
    const cells = [
      [1, 9, 'G'], [14, 0, 'D'], [7, 0, 'E'], [8, 0, 'F'],
      [16, 2, 'A'], [16, 3, 'B'], [19, 5, 'T'], [22, 0, 'O'], [0, 79, 'Z'],
    ];
    for (const [r, c, name] of cells) {
      assert(countCell(ppm, 2, r, c) > 5, `CSI 标记 ${name} 不在 (${r},${c})`);
    }
    assert(countCell(ppm, 2, 1, 8) <= 1, 'CSI G 没有从第 2 列移到第 10 列');
    const beam = cursorShape(ppm, 2, 9, 9);
    assert(beam.maxRows > (17 * 2) * 0.7, `beam 光标高度不足(${beam.maxRows})`);
    assert(beam.cols <= 6, `beam 光标过宽(${beam.cols} 列)`);

    // --- block 光标:整格反显 ---
    await waitMarker(vm, mark, 'TERMCSI: BLOCK');
    await sleep(300);
    ppm = readPPM(await shot(vm, '_dbg_termcsi_block.ppm'));
    const blockInk = countCell(ppm, 2, 9, 9);
    assert(blockInk > 9 * 2 * 17 * 2 * 0.5, `block 光标未铺满(${blockInk})`);

    // --- 退出 Alt Screen:主屏恢复,Alt 标记 Z 消失 ---
    await waitMarker(vm, mark, 'TERMCSI: MAIN');
    await sleep(300);
    ppm = readPPM(await shot(vm, '_dbg_termcsi_main.ppm'));
    assert(countCell(ppm, 2, 0, 79) === 0, '退出 Alt Screen 后 Z 仍残留');
    let bands = 0, inBand = false;
    for (let y = 0; y < ppm.h; y++) {
      let n = 0;
      for (let x = 0; x < ppm.w; x++) if (brightAt(ppm, x, y)) n++;
      if (n > 3) { if (!inBand) { bands++; inBand = true; } } else inBand = false;
    }
    assert(bands >= 3, `主屏恢复后内容过少(条带=${bands})`);

    // --- IL/DL/ICH/DCH/ECH 最终状态 ---
    await waitMarker(vm, mark, 'TERMCSI: EDIT');
    await sleep(300);
    ppm = readPPM(await shot(vm, '_dbg_termcsi_edit.ppm'));
    assert(countCell(ppm, 2, 0, 0) === 0, 'ECH/DCH: 第 0 列应为空');
    for (const [r, c, name] of [[0, 2, 'B'], [0, 3, 'C'], [0, 4, 'D'], [0, 5, 'E'], [9, 0, 'X'], [9, 1, 'Y'], [9, 2, 'Z']]) {
      assert(countCell(ppm, 2, r, c) > 5, `编辑后 ${name} 不在 (${r},${c})`);
    }

    // --- 字号:SCALE1 / SCALE3 / SCALE0 下 █ 的像素尺寸 ---
    const sizes = [];
    for (const [tag, scale] of [['TERMCSI: SCALE1', 1], ['TERMCSI: SCALE3', 3], ['TERMCSI: SCALE0', 2]]) {
      await waitMarker(vm, mark, tag);
      await sleep(300);
      ppm = readPPM(await shot(vm, `_dbg_termcsi_${scale}.ppm`));
      const box = blockBox(ppm, scale);
      const cw = 9 * scale, px = 16 * scale;
      assert(Math.abs(box.w - cw) <= 4, `${tag}: 块宽 ${box.w} != ${cw}`);
      assert(Math.abs(box.h - px) <= 6, `${tag}: 块高 ${box.h} != ${px}`);
      sizes.push(box);
    }
    assert(sizes[1].w > sizes[0].w * 2.2, '字号 3 的网格没有明显变大');
    assert(sizes[2].w > sizes[0].w * 1.6, '恢复字号 0 后网格没有回到 boot 尺寸');

    await waitMarker(vm, mark, 'TERMCSI: DONE');
    noCrash(vm);
    console.log('TERMCSI: PASS');
    await vm.stop();
  },
};
