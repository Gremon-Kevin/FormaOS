// boot/test/cases/cjk.js — UTF-8/中文 console 全链路验收
// 流程:登录 root → 跑 cjkout(输入注入 + 渲染输出双验证)
// 视觉取证:screendump PPM(legacy VGA text 面) + 可选 fb pmem。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');

// 做 root 登录(不复用 testlib.authenticate:usbdrv 注册竞速要更宽。
// 键入前等 'device registered'(HID 驱动就绪);不加预热键——space 会
// 混进用户名,Login incorrect(2026-10-09 教训)。
async function loginRoot(vm) {
  // tty 启动期一次性预热 CJK 字体(2026-10-10 起骨架懒加载:表目录 +
  // cmap/hmtx 骨架 ~1.7MB 读盘,TCG 下秒级;字形 pread + 按需光栅化)。
  // 窗口保留宽裕(TCG 启动本身多变);[tty] warming/ready 与 [font] 面包屑可见于串口。
  for (let i = 0; i < 1200 && !vm.serial().includes('FormaOS login'); i++) await sleep(1000);
  for (let i = 0; i < 60 && !vm.serial().includes('device registered'); i++) await sleep(1000);
  await vm.type('root');
  await vm.key('ret');
  let passSeen = false;
  for (let i = 0; i < 40; i++) {
    if (vm.serial().includes('Password:')) { passSeen = true; break; }
    await sleep(1000);
  }
  if (!passSeen) {
    // 竞态自救:重新登录(键入丢失时 login 会报 incorrect 重启)
    for (let i = 0; i < 90 && !vm.serial().includes('FormaOS login'); i++) await sleep(1000);
    for (let i = 0; i < 60 && !vm.serial().includes('device registered'); i++) await sleep(1000);
    await vm.type('root');
    await vm.key('ret');
    for (let i = 0; i < 40 && !vm.serial().includes('Password:'); i++) await sleep(1000);
  }
  await vm.type('root');
  await vm.key('ret');
  for (let i = 0; i < 60 && !vm.serial().includes('root@formaos'); i++) await sleep(1000);
  if (!vm.serial().includes('root@formaos')) {
    throw new Error('login failed: 未出现 root shell 提示符(按键注入竞态)');
  }
}

// —— 假通过/楔死防护(2026-10-10 cjk7 楔死复盘)——
// 1) 终态判定只看键入命令之后的串口增量(按水位切片),否则被测命令
//    楔死时启动期输出会直接判 PASS。(twolevel 服务已于 2026-10-14
//    从镜像移除——它是 dynlinker 回归测试残留,不该开机自跑。)
// 2) 楔死形态 = 内核 panic halt(KERNEL EXCEPTION)或 ring-3 进程异常终止
//    (unresolvable #PF/#GP → SIGSEGV)。出现即当场失败,不等满超时窗口。
//    (isolation.js 有意触发 ring-3 fault,这些模式只加在本测试,不动
//    testlib 共享 noCrash。)
// 3) 像素级取证:wedge 时 FB 恒 diff=0;健康渲染必然画出 CJK 位图(≫10KB)。
//    与登录后基线截图无实质差异 = 渲染冻结,判 FAIL。
const CRASH_RE = /KERNEL EXCEPTION|KERNEL PANIC|check_exception|ring-3 unresolvable fault|\[#PF\] ring-3 fault|\[#GP\] ring-3 fault/;
const path = require('path');
function crashCheck(vm, stage) {
  const s = vm.serial();
  const m = s.match(CRASH_RE);
  if (m) throw new Error(stage + ' 检测到崩溃/异常终止签名: ' + m[0]);
  if (vm.exited()) throw new Error(stage + ' QEMU 已退出(疑似三重错误)');
}
// 截图助手:先删旧文件(testlib.screendump 以"文件存在"为完成信号,残留
// 旧文件会让它立即返回陈旧内容),截图后再稍等落盘。
async function shot(vm, name) {
  const file = path.join(__dirname, '..', name).replace(/\\/g, '/');
  try { fs.unlinkSync(file); } catch {}
  const p = await vm.screendump(name);
  await sleep(300);
  if (!p) throw new Error('screendump 失败: ' + name);
  return p;
}
function ppmDiffBytes(a, b) {
  const A = fs.readFileSync(a), B = fs.readFileSync(b);
  if (A.length !== B.length) return Infinity;
  let d = 0;
  for (let i = 0; i < A.length; i++) if (A[i] !== B[i]) d++;
  return d;
}

async function run() {
  await require('../testlib').stopAllVms();
  // 内存用 testlib 默认 256M(弱设备验收):懒加载后字体占用 = ~1.7MB
  // 骨架(稀疏 mmap,字形 pread 补页)+ 字形位图 LRU(~百 KB/进程),
  // 无 fontdue 时代 ~333MB 解析峰值(那是当时被迫给 1G 的原因,已随
  // fontdue 弃用消除)。
  const vm = new Vm({ reuse: false });
  await vm.start();
  console.log('shell ready');
  // 登录后基线截图 + 串口水位:后续终态判定只认键入后的增量(见文件头)。
  const baseShot = await shot(vm, '_dbg_cjk_screen0.ppm');
  const mark1 = vm.serial().length;
  // cjkout 首跑含字体骨架读盘 + 首字形光栅化(TCG 下秒级,但可能超过
  // vm.line 内置的 30s 提示符等待)——不用它判定,交给下方显式串口终态循环。
  await vm.line('cjkout', { wait: false });
  let done = false;
  // 骨架读盘(1.98MB 稀疏设计,含 hmtx 水平 advance 表)+ 字形 pread + 光栅化。
  // 冷缓存旧实测 ~12min(TCG);2026-10-22 起文件读走 node 窗口缓存 + 共享
  // ELF 页缓存,冷启动降到秒级,300s 已留足余量(避免登录竞态时挂 15 分钟)。
  for (let i = 0; i < 300 && !done; i++) {
    crashCheck(vm, 'cjkout 阶段:');
    const tail = vm.serial().slice(mark1);
    if (tail.includes('cjkout: all green') || tail.includes('cjkout: FAIL')) done = true;
    await sleep(1000);
  }
  // 视觉:输出样本画在屏上后截图。与基线必须有实质像素差异,否则渲染
  // 管线冻结(楔死形态之一:fb diff=0)。
  const shot1 = await shot(vm, '_dbg_cjk_screen.ppm');
  const painted = ppmDiffBytes(baseShot, shot1);
  if (painted < 10000) throw new Error('帧缓冲无实质渲染(diff=' + painted + 'B)——渲染管线冻结/楔死');
  await vm.line('cjkout # again for window display');
  for (let i = 0; i < 20; i++) await sleep(1000);
  await shot(vm, '_dbg_cjk_screen3.ppm');
  noCrash(vm);
  crashCheck(vm, '终态:');
  const s = vm.serial();
  if (s.includes('[font] hmtx missing')) {
    throw new Error('字体 hmtx 未装载:拉丁 advance=0,字距会退化为按位图居中');
  }
  fs.writeFileSync(__dirname + '/_dbg_cjk.serial.log', s);
  if (!done) throw new Error('cjkout 终态未出现(键入后无输出/楔死)');
  // FAIL 只扫驱动窗口(mark1 之后):启动期噪声不参与,窗口内缺一判一。
  const driven = s.slice(mark1);
  if (driven.includes('cjkout: FAIL') || driven.includes('[FAIL]')) {
    throw new Error('存在 FAIL\n' + s.split('\n').filter(l => l.includes('FAIL')).join('\n'));
  }
  console.log('CJK SMOKE: PASS');
  await vm.stop();
}

// 双模式:导出 run 供 run_tests.js 调度(require 无副作用);直跑时
// (node boot/test/cases/cjk.js)保持原 IIFE 语义——ERR 输出 + 退出码 1。
// 此前整段是裸 IIFE:被 run_tests require 时立即副作用启动整套 VM,
// 而 mod.run 不存在报 FAIL,resetAllVms 再杀掉半途 VM(redoxfs 写中断风险)。
module.exports = { name: 'cjk', desc: 'UTF-8/中文 console 全链路验收', run };
if (require.main === module) {
  run().catch(e => { console.error('ERR:', e.message.split('\n').slice(-8).join('\n')); process.exit(1); });
}
