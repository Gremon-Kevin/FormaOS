const { Vm, assert, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'large_image',
  desc: 'dynlinker: loads and touches a PT_LOAD image beyond 256 MiB',
  async run() {
    const vm = new Vm({ mem: '512M' });
    await vm.start();
    // Loading and touching a >256 MiB image on TCG takes minutes, far beyond
    // the default command-completion wait; send without waiting and rely on
    // the PASS marker below.
    await vm.line('dynlargeimage', { wait: false });
    // 2026-10-21:>256MiB 镜像 TCG 加载+触碰实测在 150s(FORMA_TEST_TIMEOUT_SCALE=5
    // 下 30s 预算×5)边缘徘徊:单跑 212s PASS、系统负载下 206s 超时。放宽到
    // 120s(缩放后 600s 封顶);挂死与否由 noCrash+串口判定,超时只管慢。
    const screen = await waitScreen(vm, '[dynlargeimage] PASS', 120000);
    noCrash(vm);
    assert(screen.text.includes('[dynlargeimage] PASS'),
      `large image fixture did not load and execute\n--- VGA ---\n${screen.text}`);
    await vm.stop();
  },
};
