// boot/test/cases/gpucap.js — V1：guest 侧的 3D feature 读回 / capset 枚举 / ctx 建立
//
// 这不是画三角形。它只回答一个此前没有事实支撑的问题：
//   “这台 QEMU + virglrenderer 到底给不给 venus？guest 能不能建 3D ctx？”
//
// 内核只输出一行打包值（R3 限制串口日志只减不增）：
//   bits 0..3  = 协商到的 3D feature 位（VIRGL=1 / BLOB=8 / CTX_INIT=16）
//   bit  8     = 看到 venus capset
//   bit  9     = venus 上下文建立成功
//   bits 16..23= venus capset id
//   bits 24..31= venus max_version
//
// host 是否带 venus 是环境属性，不是内核行为：本机 QEMU 自带的
// libvirglrenderer 未启用 render server（venus），因此默认期望 venus=0。
// 换到带 venus 的宿主时用 FORMA_EXPECT_VENUS=1 跑，断言随之升级。
// 无论宿主如何，VIRGL 位协商与“探测链路本身跑通”都必须成立。
const { Vm, noCrash, waitText } = require('../testlib');

module.exports = {
  name: 'gpucap',
  desc: 'V1：virtio-gpu-gl——feature 读回、capset 枚举、venus ctx 探测',
  async run() {
    const expectVenus = process.env.FORMA_EXPECT_VENUS === '1';
    // 默认用 virgl（virtio-gpu-gl-pci，不带 venus）：本机 virglrenderer 没有
    // 编 render server，venus 会在 QEMU 初始化阶段直接失败（串口 0 字节）。
    // 只有在确认宿主带 venus 时才用 FORMA_EXPECT_VENUS=1 跑 venus 臂。
    const vm = new Vm({
      reuse: false,
      target: 'tty',
      authenticate: false,
      gpu: expectVenus ? 'venus' : 'virgl',
    });
    await vm.start();

    await waitText(vm, '[virtio-gpu] 3d=', { timeout: 120000, label: '3D 探测结果' });

    const serial = vm.serial();
    const m = /\[virtio-gpu\] 3d=0x([0-9a-fA-F]+)/.exec(serial);
    if (!m) throw new Error('没找到 3d= 打包行');
    const packed = parseInt(m[1], 16);
    const features = packed & 0xf;
    const venusCapset = (packed >> 8) & 1;
    const ctxOk = (packed >> 9) & 1;
    const capsetId = (packed >> 16) & 0xff;
    const maxVer = (packed >> 24) & 0xff;

    console.log(`[gpucap] 3d=${m[1]} features=0x${features.toString(16)} ` +
      `venus=${venusCapset} ctx=${ctxOk} id=${capsetId} maxver=${maxVer}`);

    if (!(features & 1)) throw new Error(`VIRGL 位没协商上: 0x${features.toString(16)}`);
    if (venusCapset !== (expectVenus ? 1 : 0)) {
      throw new Error(`venus capset 可见性与宿主预期不符: got=${venusCapset} expect=${expectVenus ? 1 : 0}`);
    }
    if (expectVenus && !ctxOk) throw new Error('venus 上下文建立被 host 拒绝');
    if (!expectVenus) {
      console.log('[gpucap] host 未提供 venus（render server 未启用），3D ctx 探测按预期未执行');
    }

    noCrash(vm);
    await vm.stop().catch(() => {});
    console.log('[gpucap] feature 读回/capset 枚举链路成立');
  },
};
