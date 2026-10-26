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

    // 发命令并返回它之后的串口增量（等到命令真正跑完：增量里出现新提示符）。
    async function sh(cmd) {
      const mark = vm.serial().length;
      await vm.line(cmd, { wait: false });
      for (let i = 0; i < 40; i++) {
        await sleep(400);
        const s = vm.serial().slice(mark);
        if (s.includes('root@formaos:')) return s;
      }
      return vm.serial().slice(mark);
    }

    const lsOut = await sh('ls /System');
    const echoOut = await sh('echo hi_there');
    const psOut = await sh('ps');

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
