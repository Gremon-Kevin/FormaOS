// 镜像打包回归:最终 disk.img 必须包含**全部用户态测试程序**,
// 以及 shfeat 依赖的 sh 本体。防止用不含测试集的镜像跑交互用例。
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'image_pack',
  desc: 'all userspace test programs + sh are packed into the image',
  async run() {
    const vm = new Vm();
    await vm.start();

    await vm.line('ls /Apps/system/sh/sh');
    await vm.line('ls /Apps/system/tests');
    // 非 tty 的 ls 每行一项;wc -l 给出测试程序数量
    await vm.line('ls -1 /Apps/system/tests | wc -l');
    await sleep(800);

    const g = await vm.vga();
    noCrash(vm);

    // sh 本体(shfeat 的依赖)必须在
    vgaHas(g, '/Apps/system/sh/sh');

    // 关键测试程序:跨目录/不同构建目标各取几个
    const must = [
      'stdhello', 'stdtest', 'stdthread',   // tools_completion 依赖
      'fpm-selftest', 'exfattest', 'spawntest',
      'mqprobe', 'ptracestress', 'nettcp',
    ];
    for (const name of must) vgaHas(g, name);

    // 数量下限:当前 test_programs 共 59 个,允许少量可选程序缺失
    const counts = g.rows
      .map(r => r.trim())
      .filter(r => /^\d+$/.test(r))
      .map(Number);
    const max = counts.length ? Math.max(...counts) : 0;
    if (max < 55) {
      throw new Error(`/Apps/system/tests 程序数量异常: 期望 >=55, 实际 ${max}\n--- VGA ---\n${g.text}`);
    }

    await vm.stop();
  },
};
