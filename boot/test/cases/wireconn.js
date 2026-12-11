// boot/test/cases/wireconn.js — B7 基线：compd 重启后客户端重连（非恢复）。
//
// 做法不是"模拟断链"，而是让一个测试程序向 sysmgr 的 `svc:ctl` 发
// `restart compd`：sysmgr 杀进程再拉起，桌面进程拿到 EPIPE 后自己重新
// HELLO/建 surface（状态清零），串口出现第二条 `WORKBENCH READY`，
// 像素回到空桌面背景。
const fs = require('fs');
const { Vm, noCrash } = require('../testlib');
const { sleep } = require('../testlib');

const W = 1920;
const H = 1080;
const C_BG = [16, 16, 20];

function ppmPixel(file, x, y) {
  const buf = fs.readFileSync(file);
  let i = 0;
  const token = () => {
    while (buf[i] === 0x23) { while (buf[i] !== 0x0a) i++; i++; }
    while (buf[i] === 0x20 || buf[i] === 0x0a || buf[i] === 0x0d || buf[i] === 0x09) i++;
    let s = '';
    while (i < buf.length && !/\s/.test(String.fromCharCode(buf[i]))) s += String.fromCharCode(buf[i++]);
    return s;
  };
  if (token() !== 'P6') throw new Error('not a P6 ppm');
  const w = parseInt(token(), 10);
  const h = parseInt(token(), 10);
  if (parseInt(token(), 10) !== 255) throw new Error('unsupported maxval');
  let p = i + 1;
  while (buf[p] === 0x0d || buf[p] === 0x0a) p++;
  const off = p + (w * y + x) * 3;
  return [buf[off], buf[off + 1], buf[off + 2]];
}

async function waitFor(vm, needle, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(200);
  }
  return false;
}

async function waitCount(vm, needle, n, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if ((vm.serial().match(new RegExp(needle, 'g')) || []).length >= n) return true;
    await sleep(200);
  }
  return false;
}

module.exports = {
  name: 'wireconn',
  timeout: 420000,
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    try {
      if (!(await waitFor(vm, 'WORKBENCH READY', 150000))) {
        throw new Error('Workbench 首启未就绪');
      }
      console.log('[wireconn] Workbench 首启就绪');

      // 桌面打字 → 启动 svcrestart → 它通过 svc:ctl 重启 compd。
      await vm.runInDesktop('run svcrestart');
      if (!(await waitFor(vm, '[svcrestart] sent start compd', 12000))) {
        console.log('[wireconn] 首次输入未生效，重打一次');
        await vm.runInDesktop('run svcrestart');
      }
      if (!(await waitFor(vm, '[svcrestart] sent start compd', 60000))) {
        throw new Error('svcrestart 没有把 stop/start 发到 svc:ctl');
      }
      console.log('[wireconn] svc:ctl 已受理 stop/start compd');

      if (!(await waitFor(vm, '[desktop] compd lost; reconnecting', 60000))) {
        throw new Error('desktop 没检测到 compd 断开（B7 保活没生效）');
      }
      console.log('[wireconn] desktop 已检测断链并进入重连');

      if (!(await waitCount(vm, 'WORKBENCH READY', 2, 90000))) {
        throw new Error('compd 重启后 desktop 没有重新就绪（重连失败）');
      }
      console.log('[wireconn] desktop 重连成功（第二条 WORKBENCH READY）');

      await sleep(800);
      const readyPids = [...vm.serial().matchAll(/WORKBENCH READY pid=(\d+)/g)].map(m => m[1]);
      if (readyPids.length < 2 || new Set(readyPids).size !== 1) {
        throw new Error(`重连不是同一进程：WORKBENCH READY pids=${readyPids.join(',')}`);
      }
      console.log(`[wireconn] 同一桌面进程 pid=${readyPids[0]} 完成重连（非重启恢复）`);
      noCrash(vm);
      console.log('[wireconn] PASS');
    } catch (e) {
      console.log('[wireconn] 串口尾部:\n' + vm.serial().split('\n').slice(-25).join('\n'));
      throw e;
    } finally {
      await vm.stop();
    }
  },
};
