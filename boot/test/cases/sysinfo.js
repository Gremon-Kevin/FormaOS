// sysinfo — 主机名与时区(libsystem + shell builtins)。
// 修改主机名会持久化到 /Config/system/hostname,因此无论断言成败都要恢复
// "formaos",避免污染后续用例的登录检测。
const { Vm, sleep, noCrash, assert } = require('../testlib');

module.exports = {
  name: 'sysinfo',
  desc: 'hostname/timezone 配置 + libsystem localtime_r/gmtime_r',
  async run() {
    const vm = new Vm();
    await vm.start();
    const mark = vm.serial().length;
    try {
      // 1) 默认值
      await vm.line('hostname');
      await vm.line('timezone');

      // 2) 设置并持久化
      await vm.line('hostname testhost');
      await vm.line('hostname');
      await vm.line('uname -n');
      await vm.line('timezone UTC+8');
      await vm.line('timezone');

      // 3) 新进程读取配置:UTC=22,UTC+8=6(次日),偏移 28800
      await vm.line('tzprobe', { wait: false });
      let done = false;
      for (let i = 0; i < 60 && !done; i++) {
        if (vm.serial().slice(mark).includes('TZPROBE: T=')) done = true;
        await sleep(100);
      }
      assert(done, 'tzprobe 未输出结果');
      await sleep(300);

      const tail = vm.serial().slice(mark);
      assert(tail.includes('TZPROBE: HOST=testhost'), 'gethostname 未读到新主机名');
      assert(
        tail.includes('UTC=22 LOCAL=6 OFF=28800 ZONE=UTC+8'),
        'localtime_r/gmtime_r 时区换算错误',
      );
    } finally {
      // 恢复默认值(即使上面断言失败)。
      try {
        await vm.line('hostname formaos');
        await vm.line('timezone UTC');
      } catch {}
    }
    noCrash(vm);
    console.log('SYSINFO: PASS');
    await vm.stop();
  },
};
