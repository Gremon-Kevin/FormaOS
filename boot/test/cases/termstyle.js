// termstyle — 像素级样式验收。
// termfeat 只看 write() 是否成功,样式/字形没画出来也会 PASS(假阴性)。
// 这里在 Alt Screen 的固定网格上放样本,抓 PPM 后逐格采样:
//   row0: c0 反显 R | c2 红 R | c4 绿底 G | c6 下划线 U | c8 斜体 I
//   row2: c0-5 ┌─┐│└┘ | c8-11 ▀▄█■ | c14-16 ⠋⠙⠹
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

module.exports = {
  name: 'termstyle',
  desc: '像素级验收:反显/红/绿底/下划线/斜体 + box/block/braille',
  async run() {
    const vm = new Vm();
    await vm.start();
    const mark = vm.serial().length;
    await vm.line('termstyle', { wait: false });

    let ready = false;
    for (let i = 0; i < 60 && !ready; i++) {
      const tail = vm.serial().slice(mark);
      if (tail.includes('TERMSTYLE: READY')) ready = true;
      if (tail.includes('TERMSTYLE: FAIL')) throw new Error('termstyle 报告 FAIL');
      await sleep(200);
    }
    if (!ready) throw new Error('未等到 TERMSTYLE: READY');

    const file = await shot(vm, '_dbg_termstyle.ppm');
    const { w, h, data } = readPPM(file);
    // 与内核 fb_info 的几何一致:80x24 网格、margin=16、cell=(8+1)x(16+1)*scale。
    const scale = (w >= 80 * 9 * 2 && h >= 24 * 17 * 2) ? 2 : 1;
    const cw = 9 * scale;
    const ch = 17 * scale;
    const margin = 16;
    const at = (r, c, x, y) => {
      const px = margin + c * cw + x;
      const py = margin + r * ch + y;
      const o = (py * w + px) * 3;
      return [data[o], data[o + 1], data[o + 2]];
    };
    const bright = (r, c, x, y) => {
      const [R, G, B] = at(r, c, x, y);
      return R + G + B > 360;
    };
    const inkCount = (r, c) => {
      let n = 0;
      for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) if (bright(r, c, x, y)) n++;
      return n;
    };

    // 反显:默认色反显后整格背景为白;旧实现只换槽位,Default 槽换不动。
    const [rr, rg, rb] = at(0, 0, 2, 2);
    assert(rr >= 180 && rg >= 180 && rb >= 180, `反显未生效:背景=(${rr},${rg},${rb})`);

    // 红字:格内存在红色主导像素。
    let red = 0;
    for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
      const [R, G, B] = at(0, 2, x, y);
      if (R > 120 && R > G + 50 && R > B + 50) red++;
    }
    assert(red > 5, `红字未渲染(红像素=${red})`);

    // 绿底:背景像素绿色主导。
    const [gr, gg, gb] = at(0, 4, 2, 2);
    assert(gg > 100 && gg > gr + 40 && gg > gb + 40, `绿底未渲染:背景=(${gr},${gg},${gb})`);

    // 下划线:格底两行内有横线(B 与格宽同量级)。
    let line = 0;
    for (let y = ch - 3; y < ch; y++) for (let x = 0; x < cw; x++) if (bright(0, 6, x, y)) line++;
    assert(line >= cw * 0.8, `下划线未渲染(底部亮像素=${line})`);

    // 斜体:与相邻正常 I 比较墨迹重心;合成斜体应把上半部整体右移。
    const centroidX = (r, c) => {
      let sx = 0, n = 0;
      for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
        if (bright(r, c, x, y)) { sx += x; n++; }
      }
      return n ? sx / n : 0;
    };
    const ci = centroidX(0, 8);
    const cn = centroidX(0, 10);
    assert(inkCount(0, 10) > 5, '正常 I 未渲染(斜体基线缺失)');
    assert(ci > cn + 1.0, `斜体无倾斜(italic=${ci.toFixed(1)}, normal=${cn.toFixed(1)})`);

    // 粗体/半亮:与相邻正常 B/D 比较覆盖率/亮度。
    assert(inkCount(0, 14) > inkCount(0, 16) * 1.05, '粗体未增粗');
    const inkSum = (r, c) => {
      let s = 0;
      for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
        const [R, G, B] = at(r, c, x, y);
        s += R + G + B;
      }
      return s;
    };
    assert(inkSum(0, 18) > 0 && inkSum(0, 18) < inkSum(0, 20) * 0.9, 'dim 未变暗');

    // box: ┌ 有墨;─ 存在一条横贯格宽的水平线;│ 存在一条纵贯格高的竖线。
    assert(inkCount(2, 0) > 10, 'box ┌ 未渲染');
    let hbest = 0;
    for (let y = 0; y < ch; y++) {
      let n = 0;
      for (let x = 0; x < cw; x++) if (bright(2, 1, x, y)) n++;
      if (n > hbest) hbest = n;
    }
    assert(hbest > cw * 0.6, `box ─ 横向不连续(最长行=${hbest}/${cw})`);
    let vbest = 0;
    for (let x = 0; x < cw; x++) {
      let n = 0;
      for (let y = 0; y < ch; y++) if (bright(2, 3, x, y)) n++;
      if (n > vbest) vbest = n;
    }
    assert(vbest > ch * 0.6, `box │ 纵向不连续(最长列=${vbest}/${ch})`);

    // block: █ 应铺满大部分格;braille 点阵应有可见墨。
    const full = inkCount(2, 10);
    assert(full > cw * ch * 0.5, `block █ 未铺满(${full}/${cw * ch})`);
    assert(inkCount(2, 14) > 8, 'braille 未渲染');

    // 闪烁:连续抓 5 帧(每帧 ~550ms),必须同时看到"有 F"和"无 F"两种相位。
    // 两次抓屏很容易正好跨过整数个 1s 周期而看不出差异,必须多帧。
    const blinkCount = (ppm) => {
      let n = 0;
      for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
        const px = margin + 12 * cw + x;
        const py = margin + 0 * ch + y;
        const o = (py * ppm.w + px) * 3;
        if (ppm.data[o] + ppm.data[o + 1] + ppm.data[o + 2] > 360) n++;
      }
      return n;
    };
    const counts = [inkCount(0, 12)];
    for (let i = 0; i < 5; i++) {
      await sleep(250);
      const f = await shot(vm, `_dbg_termstyle_blink${i}.ppm`);
      counts.push(blinkCount(readPPM(f)));
    }
    assert(Math.max(...counts) > 5, `blink 字形未渲染(${counts.join('/')})`);
    assert(new Set(counts).size > 1, `blink 未翻转(${counts.join('/')})`);

    let done = false;
    for (let i = 0; i < 60 && !done; i++) {
      if (vm.serial().slice(mark).includes('TERMSTYLE: DONE')) done = true;
      await sleep(200);
    }
    assert(done, '未等到 TERMSTYLE: DONE');
    noCrash(vm);
    console.log('TERMSTYLE: PASS');
    await vm.stop();
  },
};
