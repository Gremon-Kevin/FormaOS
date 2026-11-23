// boot/test/cases/stdtest.js - real Rust std regression
// Covers stdout, args/env, cwd, fs metadata, allocation, and time.
// 串口是权威文本源：VGA 文本面在 framebuffer/tty 接管后偶发不镜像，
// 曾把一次完整 PASS 的运行误判成 `cwd=` 缺失。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'stdtest',
  desc: 'Real Rust std: io/env/fs/time/allocation regression',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('stdtest');
    await waitScreenOrSerial(vm, '[stdtest] done', 20000);
    noCrash(vm);
    const s = vm.serial();
    serialHas(s, '[stdtest] starting');
    serialHas(s, '[stdtest] args: PASS');
    serialHas(s, '[stdtest] env: PASS');
    serialHas(s, '[stdtest] cwd=');
    serialHas(s, '[stdtest] fs: PASS');
    serialHas(s, '[stdtest] stat: PASS');
    serialHas(s, '[stdtest] alloc: PASS');
    serialHas(s, '[stdtest] time: PASS');
    serialHas(s, '[stdtest] mmap-alloc: PASS');
    serialHas(s, '[stdtest] done');
    await vm.stop();
  },
};
