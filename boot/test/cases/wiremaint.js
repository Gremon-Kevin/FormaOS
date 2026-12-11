// boot/test/cases/wiremaint.js — B7 维护/恢复模式：compd 长时间不可用时
// desktop 不能每 200ms 空转重试，要打 `[desktop] maintenance` 并降频探测；
// compd 回来后同进程重连（第二条 WORKBENCH READY，pid 不变）。
//
// `svcrestart off` 先 disable（sysmgr 不会按 restart=true 自动拉起）再 stop，
// 停 3s 再 enable+start；桌面在 3s 里累计 ≥3 次连接失败，进维护模式。
const { Vm, noCrash } = require('../testlib');
const { sleep } = require('../testlib');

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
  name: 'wiremaint',
  desc: 'B7 维护模式：compd 连续不可用 → maintenance；恢复后同进程重连',
  timeout: 420000,
  async run() {
    const vm = new Vm({ reuse: false, target: 'gui' });
    await vm.start();
    try {
      if (!(await waitFor(vm, 'WORKBENCH READY', 150000))) {
        throw new Error('Workbench 首启未就绪');
      }
      console.log('[wiremaint] Workbench 首启就绪');

      await vm.runInDesktop('run svcrestart off');
      if (!(await waitFor(vm, '[svcrestart] off: disabled compd', 12000))) {
        console.log('[wiremaint] 首次输入未生效，重打一次');
        await vm.runInDesktop('run svcrestart off');
      }
      if (!(await waitFor(vm, '[svcrestart] off: disabled compd', 60000))) {
        throw new Error('svcrestart off 没有把 disable/stop 发到 svc:ctl');
      }
      console.log('[wiremaint] compd 已被 disable+stop');

      if (!(await waitFor(vm, '[desktop] maintenance: compd unavailable', 60000))) {
        throw new Error('desktop 没有进入维护模式（3 次失败判据没生效）');
      }
      console.log('[wiremaint] desktop 进入维护模式');

      if (!(await waitFor(vm, '[desktop] maintenance: svc:ui reachable, resuming', 60000))) {
        throw new Error('compd 恢复后 desktop 没有退出维护模式');
      }
      console.log('[wiremaint] desktop 已退出维护模式');

      if (!(await waitCount(vm, 'WORKBENCH READY', 2, 90000))) {
        throw new Error('compd 恢复后 desktop 没有重新就绪');
      }
      await sleep(600);
      const readyPids = [...vm.serial().matchAll(/WORKBENCH READY pid=(\d+)/g)].map(m => m[1]);
      if (readyPids.length < 2 || new Set(readyPids).size !== 1) {
        throw new Error(`维护恢复不是同一进程：WORKBENCH READY pids=${readyPids.join(',')}`);
      }
      console.log(`[wiremaint] 同一桌面进程 pid=${readyPids[0]} 从维护模式恢复`);
      noCrash(vm);
      console.log('[wiremaint] PASS');
    } catch (e) {
      console.log('[wiremaint] 串口尾部:\n' + vm.serial().split('\n').slice(-30).join('\n'));
      throw e;
    } finally {
      await vm.stop();
    }
  },
};
