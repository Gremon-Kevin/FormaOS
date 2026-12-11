// boot/test/cases/shell.js — shell 内建：ls 列目录 / echo 回显 / ps 行解析
//
// 判据走**串口增量**：VGA 只有 24 行可见区，`ls /System` 的输出会把 ps 行
// 挤出屏幕，单次抓屏断言天然不稳（曾稳定假失败）。
const { Vm, noCrash, sleep, assert } = require('../testlib');

module.exports = {
  name: 'shell',
  desc: 'shell 内建：ls 列目录 / echo 回显 / ps 行解析',
  async run() {
    const vm = new Vm();
    await vm.start();

    // 发命令并返回它之后的串口增量。用 `line` 的提示符等待（wait:true）：
    // 手写轮询 'root@formaos' 会撞上**上一条**命令提示符的尾部字节，
    // 在 ps 输出到达前就返回（联跑时实测假失败）。
    async function sh(cmd) {
      const mark = vm.serial().length;
      await vm.line(cmd);
      return vm.serial().slice(mark);
    }

    const lsOut = await sh('ls /System');
    const echoOut = await sh('echo hi_there');
    // ps 是动态程序：dynlinker 启动在 TCG 下可能晚于提示符返回，
    // 显式轮询表头，避免按键入时序误判"缺表头"。
    const psMark = vm.serial().length;
    await vm.line('ps');
    let psOut = '';
    for (let i = 0; i < 100; i++) {
      psOut = vm.serial().slice(psMark);
      // 等到整张表（不只表头）都到达：4 核下 ps 输出可能分段到达，
      // 只等 'NAME' 会在进程行之前返回，造成"缺 idle"的假失败。
      if (psOut.includes('NAME') && psOut.includes('idle') && psOut.includes('init')) break;
      await sleep(200);
    }

    noCrash(vm);
    assert(lsOut.includes('bin'), `ls /System 未列出 bin:\n${lsOut}`);
    assert(echoOut.includes('hi_there'), `echo 未回显:\n${echoOut}`);
    // ps 行解析：表头 + idle(PID0) + init(PID1)
    // 注意表头是多空格对齐的（`  PID  PPID  STATE  NAME`），压空白再比。
    const psFlat = psOut.replace(/\s+/g, ' ');
    assert(psFlat.includes('PID PPID STATE NAME'), `ps 缺表头:\n${psOut}`);
    assert(psOut.includes('idle'), `ps 未列出 idle(PID0):\n${psOut}`);
    assert(psOut.includes('init'), `ps 未列出 init(PID1):\n${psOut}`);
    await vm.stop();
  },
};
