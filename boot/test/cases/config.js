// boot/test/cases/config.js — config(1) Phase 0 只读回归。
// 覆盖：直接命令解析、list/get/check/diff/--json、用户变量开放命名空间、
// 外部文件只读展示、未知键提示。不修改系统配置。
const { Vm, noCrash, sleep, checkAlive } = require('../testlib');

async function waitSerial(vm, needle, ms = 10000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm);
    if (vm.serial().includes(needle)) return true;
    await sleep(100);
  }
  return false;
}

async function waitTail(vm, mark, needle, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm);
    if (vm.serial().slice(mark).includes(needle)) return true;
    await sleep(100);
  }
  return false;
}

async function send(vm, cmd, needle, ms = 20000) {
  const mark = vm.serial().length;
  vm.serialSock.write(cmd + '\n');
  const hit = (chunk) => (needle instanceof RegExp ? needle.test(chunk) : chunk.includes(needle));
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm);
    const chunk = vm.serial().slice(mark);
    if (hit(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

module.exports = {
  name: 'config',
  desc: 'config(1) Phase 1-4：变量/文件系统/网络/服务声明写入、TUI 编辑、登录读取用户变量',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    await sleep(3000);
    try {
      const ver = await send(vm, 'config --version', /Phase 4/);
      if (!/config 0\.1\.0/.test(ver) || !/Phase 4/.test(ver)) {
        throw new Error('config --version 输出不符合预期\n' + ver);
      }


      const list = await send(vm, 'config list', /net\.gateway/);
      if (!/env\.PATH/.test(list) || !/net\.gateway/.test(list)) {
        throw new Error('config list 缺少已知键\n' + list);
      }

      const gw = await send(vm, 'config net.gateway', /10\.0\.2\.2/);
      if (!/10\.0\.2\.2/.test(gw)) {
        throw new Error('config net.gateway 未显示默认值\n' + gw);
      }

      const path = await send(vm, 'config env.PATH', /Apps\/system/);
      if (!/Apps\/system/.test(path)) {
        throw new Error('config env.PATH 未显示系统 PATH\n' + path);
      }

      const json = await send(vm, 'config list --json', /"key":"env\.PATH"/);
      if (!/"key":"env\.PATH"/.test(json)) {
        throw new Error('config list --json 缺少 env.PATH\n' + json);
      }

      const check = await send(vm, 'config check --json', /"errors":\[\]/);
      if (!/"errors":\[\]/.test(check)) {
        throw new Error('config check --json 在干净镜像上出现错误\n' + check);
      }

      // Phase 1/2：用户/系统变量与文件系统写入。
      await send(vm, 'config --user env.EDITOR /System/bin/edit --json', /"ok":true/);
      const userSet = await send(vm, 'config --user env.EDITOR', /System\/bin\/edit/);
      if (!/System\/bin\/edit/.test(userSet)) {
        throw new Error('用户变量写入后未读回\n' + userSet);
      }
      await send(vm, 'config --reset --user env.EDITOR --json', /"action":"reset"/);

      await send(vm, 'config fs.case_sensitive true', /case_sensitive = true/);
      const fsSet = await send(vm, 'config fs.case_sensitive', /= true/);
      if (!/= true/.test(fsSet)) {
        throw new Error('fs.case_sensitive 写入后未读回\n' + fsSet);
      }
      await send(vm, 'config --reset fs.case_sensitive', /case_sensitive = false/);

      // Phase 3：网络声明写入与校验。
      const netDefault = await send(vm, 'config net.address', /10\.0\.2\.15\/24/);
      if (!/= 10\.0\.2\.15\/24/.test(netDefault)) {
        throw new Error('config net.address 未显示默认值\n' + netDefault);
      }
      await send(vm, 'config net.address 10.0.2.16/24 --json', /"ok":true/);
      const netSet = await send(vm, 'config net.address', /10\.0\.2\.16\/24/);
      if (!/= 10\.0\.2\.16\/24/.test(netSet)) {
        throw new Error('net.address 写入后未读回\n' + netSet);
      }
      // stderr 的中文在 console 上可能被转码；只断言 ASCII 片段。
      const badGw = await send(vm, 'config net.gateway 192.168.1.1; echo exit:$?', /exit:3/);
      if (!/10\.0\.2\.16\/24/.test(badGw)) {
        throw new Error('跨子网网关未被拒绝\n' + badGw);
      }
      await send(vm, 'config --reset net.address', /network\.conf: net\.address/);
      const netReset = await send(vm, 'config net.address', /10\.0\.2\.15\/24/);
      if (!/= 10\.0\.2\.15\/24/.test(netReset)) {
        throw new Error('net.address 未恢复默认\n' + netReset);
      }

      // Phase 4：服务声明 enabled/order；关键服务停用需 --force。
      const svcEnabled = await send(vm, 'config svc.login.enabled', /= true/);
      if (!/= true/.test(svcEnabled)) {
        throw new Error('config svc.login.enabled 未显示默认 true\n' + svcEnabled);
      }
      const critical = await send(vm, 'config svc.login.enabled false; echo exit:$?', /exit:3/);
      if (!/--force/.test(critical)) {
        throw new Error('关键服务停用未被拒绝\n' + critical);
      }
      await send(vm, 'config svc.login.order 20 --json', /"ok":true/);
      const orderSet = await send(vm, 'config svc.login.order', /= 20\b/);
      if (!/= 20\b/.test(orderSet)) {
        throw new Error('svc.login.order 写入后未读回\n' + orderSet);
      }
      const orderReset = await send(vm, 'config --reset svc.login.order', /service\.conf: svc\.login\.order/);
      const orderAfter = await send(vm, 'config svc.login.order', /svc\.login\.order/);
      if (/= 20\b/.test(orderAfter) || !/service\.conf: svc\.login\.order/.test(orderReset)) {
        throw new Error('svc.login.order 未恢复默认\n' + orderReset + orderAfter);
      }

      // 用户变量是开放命名空间：手工加一个变量也应被识别。
      await vm.line('mkdir /Home/root/.config');
      await vm.line('echo MY_TEST=1 > /Home/root/.config/environment.conf');
      const userEnv = await send(vm, 'config env.MY_TEST --json', /"key":"env\.MY_TEST"/);
      if (!/"key":"env\.MY_TEST"/.test(userEnv)) {
        throw new Error('config 未识别手工添加的用户变量\n' + userEnv);
      }
      await vm.line('rm -rf /Home/root/.config');

      // 未注册文件只提示，不报错。
      await vm.line('echo x > /Config/system/acme.conf');
      const external = await send(vm, 'config check --json', /acme\.conf/, 30000);
      if (!/acme\.conf/.test(external) || !/"errors":\[\]/.test(external)) {
        throw new Error('config check 未把未知文件当外部文件处理\n' + external);
      }
      await vm.line('rm -f /Config/system/acme.conf');

      // 未知键给出建议，退出码非 0。
      const unknown = await send(vm, 'config net.gatway; echo exit:$?', /exit:2/);
      if (!/net\.gateway/.test(unknown) || !/exit:2/.test(unknown)) {
        throw new Error('未知键未给出建议或退出码不对\n' + unknown);
      }

      // 默认进入全屏 TUI：方向键到文件系统页，e 编辑 → 确认 → 写入 → q 退出。
      vm.serialSock.write('config\n');
      if (!(await waitSerial(vm, '\x1b[?1049h', 15000))) {
        throw new Error('config 未进入全屏 TUI（缺少 alternate screen 序列）');
      }
      for (let i = 0; i < 4; i++) {
        vm.serialSock.write('\x1b[B');
        await sleep(150);
      }
      vm.serialSock.write('\r');
      await sleep(300);
      vm.serialSock.write('e');
      await sleep(300);
      vm.serialSock.write('\x7f'.repeat(5));
      vm.serialSock.write('true');
      await sleep(200);
      vm.serialSock.write('\r');
      if (!(await waitSerial(vm, '[y/N]', 8000))) {
        throw new Error('TUI 编辑未出现确认提示');
      }
      vm.serialSock.write('y');
      // 串口上中文与内核事件日志可能按字节交错；用落盘结果做权威断言。
      await sleep(1500);
      vm.serialSock.write('q');
      if (!(await waitSerial(vm, '\x1b[?1049l', 10000))) {
        throw new Error('config 退出后未恢复主屏幕');
      }
      const tuiFs = await send(vm, 'config fs.case_sensitive', /= true/);
      if (!/= true/.test(tuiFs)) {
        throw new Error('TUI 编辑未持久化 fs.case_sensitive\n' + tuiFs);
      }
      await send(vm, 'config --reset fs.case_sensitive', /case_sensitive = false/);

      // Phase 1：登录读取用户变量（logout → login → $FORMA_CFG_TEST）。
      await send(vm, 'config --user env.FORMA_CFG_TEST hello --json', /"ok":true/);
      let mark = vm.serial().length;
      vm.serialSock.write('exit\n');
      if (!(await waitTail(vm, mark, 'FormaOS login:', 25000))) {
        throw new Error('退出 shell 后未重新出现登录提示');
      }
      mark = vm.serial().length;
      vm.serialSock.write('root\n');
      if (!(await waitTail(vm, mark, 'Password:', 15000))) {
        throw new Error('重新登录时未出现密码提示');
      }
      mark = vm.serial().length;
      vm.serialSock.write('root\n');
      if (!(await waitTail(vm, mark, 'root@formaos', 25000))) {
        throw new Error('重新登录后未出现 shell 提示符');
      }
      const userEnvSeen = await send(vm, 'echo $FORMA_CFG_TEST', /hello/);
      if (!/hello/.test(userEnvSeen)) {
        throw new Error('登录未读取用户环境变量\n' + userEnvSeen);
      }
      await send(vm, 'config --reset --user env.FORMA_CFG_TEST', /environment\.conf/);

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
