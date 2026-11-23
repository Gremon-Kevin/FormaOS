// boot/test/cases/_svc_kill.js — 服务崩溃隔离用例的公共流程。
// 1) 启动到 shell；2) 从 serial 里取服务 PID；3) SIGTERM；
// 4) 等 sysmgr 用新 PID 重启；5) hello 仍通过（无关组件不受影响）。
const { Vm, noCrash, sleep } = require('./testlib');

function startMatches(serial, service) {
  const re = new RegExp(`started ${service} pid=\\x00*\\s*(\\d+)`, 'g');
  const out = [];
  let m;
  while ((m = re.exec(serial)) !== null) out.push(Number(m[1]));
  return out;
}

/// 串口同时承载内核结构化事件（`[EV] d/a/b/c` 四行）与用户输出。事件可能
/// 落在用户一行的中间（`pid=` 与数字之间），解析前先去整块事件。
function stripEvents(serial) {
  return serial.replace(
    /\[EV\] d\|code=0x[0-9a-f]+\r?\n\[EV\] a=0x[0-9a-f]+\r?\n\[EV\] b=0x[0-9a-f]+\r?\n\[EV\] c=0x[0-9a-f]+\r?\n/gi,
    ''
  );
}

async function waitFor(fn, tries = 120, step = 500) {
  for (let i = 0; i < tries; i++) {
    const v = fn();
    if (v) return v;
    await sleep(step);
  }
  return null;
}

async function runKillCase({ service, extra = [], beforeKill = null, afterRestart = null, readyText = null }) {
  await require('./testlib').stopAllVms();
  const vm = new Vm({ reuse: false, extra });
  try {
    await vm.start();
    const first = await waitFor(() => {
      const pids = startMatches(stripEvents(vm.serial()), service);
      return pids.length ? pids[pids.length - 1] : null;
    });
    if (!first) {
      require('fs').writeFileSync(__dirname + `/cases/_dbg_${service}_kill.log`, vm.serial());
      throw new Error(`${service} 未启动\n${vm.serial().split('\n').slice(-40).join('\n')}`);
    }
    if (beforeKill) await beforeKill(vm);
    if (readyText) {
      const up = await waitFor(() => vm.serial().includes(readyText), 120, 500);
      if (!up) {
        require('fs').writeFileSync(__dirname + `/cases/_dbg_${service}_kill.log`, vm.serial());
        throw new Error(`${service} 未就绪(${readyText})\n${vm.serial().split('\n').slice(-40).join('\n')}`);
      }
    }

    await vm.line(`kill -TERM ${first}`);

    const restarted = await waitFor(() => {
      const pids = startMatches(stripEvents(vm.serial()), service);
      return pids.length >= 2 && pids.some(p => p !== first) ? pids[pids.length - 1] : null;
    }, 120, 500);
    if (!restarted) {
      require('fs').writeFileSync(__dirname + `/cases/_dbg_${service}_kill.log`, vm.serial());
      throw new Error(`${service} 未被 sysmgr 重启\n${vm.serial().split('\n').slice(-40).join('\n')}`);
    }

    if (afterRestart) await afterRestart(vm);

    await vm.line('hello');
    const done = await waitFor(() => vm.serial().includes('heap allocation OK'), 120, 500);
    if (!done) throw new Error(`kill ${service} 后 hello 未完成\n${vm.serial().split('\n').slice(-40).join('\n')}`);
    noCrash(vm);
    return { first, restarted };
  } finally {
    await vm.stop();
  }
}

module.exports = { runKillCase };
