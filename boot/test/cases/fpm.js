// boot/test/cases/fpm.js — fpm 彻底接入 FormaOS 的端到端验证。
// 覆盖：CLI 版本、doctor（内核 verify）、/Config/fpm/pkgcache 离线本地源
// install（内核 prepare/commit）→ list（内核注册表）→ remove 闭环。
const { Vm, noCrash, sleep, checkAlive } = require('../testlib');

// 经串口发送命令并按增量文本匹配关键输出（规避后台 beat 刷屏对提示符的干扰）。
// needle 既可是字符串（includes）也可是正则（test）。
async function send(vm, cmd, needle, ms = 30000) {
  const mark = vm.serial().length;
  vm.serialSock.write(cmd + '\n');
  const hit = (chunk) => (needle instanceof RegExp ? needle.test(chunk) : chunk.includes(needle));
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm); // QEMU 退出时立刻带 stderr 失败，不要空等超时
    const chunk = vm.serial().slice(mark);
    if (hit(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

module.exports = {
  name: 'fpm',
  desc: 'fpm 系统接入：doctor + 内核 install/verify/tamper/lease/list/remove 闭环',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false, mem: '512M' });
    await vm.start();
    await sleep(3000);
    try {
      const ver = await send(vm, 'fpm -V', /fpm \d+\.\d+\.\d+/);
      if (!/fpm \d+\.\d+\.\d+/.test(ver)) {
        throw new Error('fpm -V 未输出预期版本\n' + ver);
      }
      await sleep(2000);

      // 镜像按 /Apps/system 实际内容烘焙 registry，测试镜像与生产镜像条目数不同。
      const doctor = await send(vm, 'fpm doctor', /doctor: \d+\/\d+ healthy/);
      const summary = doctor.match(/doctor: (\d+)\/(\d+) healthy/);
      if (!summary || summary[1] !== summary[2] || summary[2] === '0') {
        throw new Error('doctor 存在不健康条目\n' + doctor);
      }
      await sleep(2000);

      const installed = await send(vm, 'fpm install org.forma.hello', 'installed Forma Hello');
      if (!installed.includes('installed Forma Hello')) {
        throw new Error('本地源 install 失败\n' + installed);
      }
      await sleep(2000);

      // 用户 bundle 通过 trusted 系统库索引加载 libsystem.so。
      const ran = await send(vm, 'fpm run org.forma.hello', '#', 60000);
      if (!ran.includes('#') || /dependency load failed|exit status: 127/.test(ran)) {
        throw new Error('bundle 动态加载失败\n' + ran);
      }
      await sleep(1000);

      const verified = await send(vm, 'fpm verify org.forma.hello', 'installed bundle org.forma.hello ok');
      if (!verified.includes('installed bundle org.forma.hello ok')) {
        throw new Error('内核 verify 未通过\n' + verified);
      }
      await sleep(2000);

      // SYS_BUNDLE_SET_FLAGS(931)：设备端 enable/disable 走内核标志位。
      const disabled = await send(vm, 'fpm disable org.forma.hello', 'disabled Forma Hello');
      if (!disabled.includes('disabled Forma Hello')) {
        throw new Error('fpm disable 未走内核 SET_FLAGS\n' + disabled);
      }
      await sleep(2000);

      // 篡改已安装文件 → 内核 verify 必须拒绝（全树 checksum）。
      await send(vm, 'echo x >> /Apps/user/org.forma.hello/1.0.0/bin/hello', '#');
      const tampered = await send(vm, 'fpm verify org.forma.hello', 'file checksum mismatch');
      if (!tampered.includes('file checksum mismatch')) {
        throw new Error('篡改后 verify 未检测到 checksum mismatch\n' + tampered);
      }
      await sleep(2000);

      // 用完整路径作为 needle，等待整行输出完成（避免在名称处过早返回）。
      const list = await send(vm, 'fpm list', '/Apps/user/org.forma.hello/1.0.0');
      if (!list.includes('/Apps/user/org.forma.hello/1.0.0')) {
        throw new Error('fpm list 未登记已安装实例\n' + list);
      }
      await sleep(2000);

      const removed = await send(vm, 'fpm remove org.forma.hello', 'removed Forma Hello');
      if (!removed.includes('removed Forma Hello')) {
        throw new Error('fpm remove 失败\n' + removed);
      }
      await sleep(2000);

      // init 租约协议 + install_system 授权边界。
      // 串口逐字符输入在负载下会丢/延迟字符（KI-3），命令越短越稳；失败
      // 重试一次（命令是幂等的：init 只按 pid+update_id 授权）。
      let lease = await send(vm, 'fpm lease-probe t', 'lease: granted', 40000);
      if (!lease.includes('lease: granted')) {
        lease = await send(vm, 'fpm lease-probe t', 'lease: granted', 40000);
      }
      if (!lease.includes('lease: granted')) {
        throw new Error('init 未授予升级租约\n' + lease);
      }
      await sleep(2000);

      // 未签名包：内核 prepare 必须拒绝（放在最后，失败清理即使变慢也不影响后续命令）。
      const unsigned = await send(vm, 'fpm install org.forma.unsigned', 'kernel prepare failed');
      if (!unsigned.includes('kernel prepare failed')) {
        throw new Error('未签名包未被内核 prepare 拒绝\n' + unsigned);
      }

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
