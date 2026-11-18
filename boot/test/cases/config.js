// boot/test/cases/config.js — config(1) Phase 0 只读回归。
// 覆盖：直接命令解析、list/get/check/diff/--json、用户变量开放命名空间、
// 外部文件只读展示、未知键提示。不修改系统配置。
const { Vm, noCrash, sleep, checkAlive } = require('../testlib');

const absX = (px) => Math.max(0, Math.min(32767, Math.round(px * 32767 / 1920)));
const absY = (py) => Math.max(0, Math.min(32767, Math.round(py * 32767 / 1080)));
const cellX = (col) => 16 + col * 18 + 9;
const cellY = (row) => 16 + row * 34 + 17;

// 内核 [EV] 事件日志会按字节插入串口流，拆断被测程序的 UTF-8/ASCII 行。
// 去掉这些行后，剩余字节就是程序原始输出。
function stripEv(text) {
  const noise = /\[(EV|XR|XH|SCHED|usbdrv|dynlinker|font|AHCI|sh|PMM|AUDIT)\][^\n]*\n/g;
  return text.replace(noise, '').replace(/\[(EV|XR|XH|SCHED|PMM|AUDIT)\][^\n]*$/gm, '');
}

async function waitSerial(vm, needle, ms = 10000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm);
    if (stripEv(vm.serial()).includes(needle)) return true;
    await sleep(100);
  }
  return false;
}

async function waitTail(vm, mark, needle, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkAlive(vm);
    if (stripEv(vm.serial().slice(mark)).includes(needle)) return true;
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
    const chunk = stripEv(vm.serial().slice(mark));
    if (hit(chunk)) return chunk;
    await sleep(100);
  }
  return stripEv(vm.serial().slice(mark));
}

module.exports = {
  name: 'config',
  desc: 'config(1) Phase 1-5：写入/TUI 暂存/登录变量/网络与服务运行时/外部只读视图',
  async run() {
    await require('../testlib').stopAllVms();
    const vm = new Vm({ reuse: false });
    await vm.start();
    await sleep(3000);
    try {
      // 先确认 shell 行编辑器已就绪，避免第一条命令在登录收尾阶段丢失。
      const readyMark = vm.serial().length;
      await send(vm, 'echo shell-ready', /shell-ready/, 30000);
      await waitTail(vm, readyMark, 'root@formaos', 15000);
      await sleep(500);
      const ver = await send(vm, 'config --version', /Phase 5/);
      const verDone = vm.serial().length;
      await waitTail(vm, verDone, 'root@formaos', 15000);
      await sleep(300);
      if (!/config 0\.1\.0/.test(ver) || !/Phase 5/.test(ver)) {
        throw new Error('config --version 输出不符合预期\n' + ver);
      }

      // 帮助输出改写到文件，避免长文本被 [EV]/[XR] 串口日志拆断。
      const helpCmd = 'config --help > /tmp/config-help.txt; echo H$(wc -l < /tmp/config-help.txt)H';
      let help = await send(vm, helpCmd, /H\d+H/, 30000);
      if (!/H\d+H/.test(help)) {
        help = await send(vm, 'config help > /tmp/config-help.txt; echo H$(wc -l < /tmp/config-help.txt)H', /H\d+H/, 30000);
      }
      const helpLines = Number((help.match(/H(\d+)H/) || [])[1] || 0);
      if (!(helpLines > 40)) {
        throw new Error('config --help 输出不完整（行数 ' + helpLines + '）\n' + help);
      }

      // LC_ALL=C 自动英文。
      const enVer = await send(vm, 'LC_ALL=C config --version', /Phase 5/);
      const enVerDone = vm.serial().length;
      await waitTail(vm, enVerDone, 'root@formaos', 15000);
      await sleep(300);
      if (!/config 0\.1\.0 \(Phase 5/.test(enVer)) {
        throw new Error('LC_ALL=C 未切换英文版本输出\n' + enVer);
      }
      // shell 的 `VAR=x cmd` 会把这个变量留在环境里；恢复中文断言前清掉。
      await send(vm, 'unset LC_ALL; echo locale-reset', /locale-reset/);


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

      // 常驻服务：纯 daemon 不在 PATH；只能通过 service enable 启动。
      for (const name of ['console', 'tty', 'login', 'netstack', 'usbdrv']) {
        const miss = await send(vm, `${name}; echo exit:$?`, /exit:127/, 20000);
        if (!/exit:127/.test(miss)) {
          throw new Error(`daemon '${name}' 仍可被 shell 直接运行\n` + miss);
        }
      }
      const svcList = await send(vm, 'service list', /State\/services\/login/, 30000);
      if (!/State\/services\/console/.test(svcList)
          || !/State\/services\/tty/.test(svcList)
          || !/State\/services\/login/.test(svcList)) {
        throw new Error('service list 未列出纯 daemon\n' + svcList);
      }
      const svcStatus = await send(vm, 'service status console', /running/, 20000);
      if (!/running/.test(svcStatus)) {
        throw new Error('service status console 未显示 running\n' + svcStatus);
      }
      const direct = await send(vm, '/State/services/console; echo exit:$?', /exit:1/, 20000);
      if (!/exit:1/.test(direct)) {
        throw new Error('直接运行 console 未被环境守卫拒绝\n' + direct);
      }
      const devUi = await send(vm, 'devmgr devices', /device/, 20000);
      if (!/device/.test(devUi)) {
        throw new Error('devmgr 前台界面未显示设备表\n' + devUi);
      }
      const kmods = await send(vm, 'devmgr kmods', /name=ahci/, 30000);
      if (!/name=ahci/.test(kmods) || !/name=xhci/.test(kmods) || !/state=loaded/.test(kmods)) {
        throw new Error('devmgr kmods 未显示已装载模块\n' + kmods);
      }
      // 运行时装载只允许非引导模块 + 空闲 slot；引导模块/不存在模块直接拒绝。
      const bootOnly = await send(vm, 'devmgr kmod-load ahci', /failed err=22/, 20000);
      if (!/failed err=22/.test(bootOnly)) {
        throw new Error('kmod-load 未拒绝引导模块\n' + bootOnly);
      }
      const missing = await send(vm, 'devmgr kmod-load nope', /failed err=2/, 20000);
      if (!/failed err=2/.test(missing)) {
        throw new Error('kmod-load 未拒绝不存在模块\n' + missing);
      }
      // QEMU 测试机没有 virtio-blk：该模块已装载但无活跃驱动，可安全卸载。
      const unload = await send(vm, 'devmgr kmod-unload virtio_blk', /kmod-unload (ok|failed err=)/, 30000);
      if (!/kmod-unload ok/.test(unload)) {
        throw new Error('kmod-unload 未能卸载空闲 virtio_blk\n' + unload);
      }
      const afterUnload = await send(vm, 'devmgr kmods', /virtio_blk/, 20000);
      if (!/name=virtio_blk .*state=disabled|state=disabled .*name=virtio_blk/.test(afterUnload)) {
        throw new Error('kmods 未显示 virtio_blk disabled\n' + afterUnload);
      }
      const busy = await send(vm, 'devmgr kmod-unload xhci', /failed err=16/, 20000);
      if (!/failed err=16/.test(busy)) {
        throw new Error('kmod-unload 未拒绝活跃驱动\n' + busy);
      }
      const nonRoot = await send(
        vm,
        'sudo -u user1 devmgr kmod-load ahci; echo exit:$?',
        /exit:1|err=1/,
        30000,
      );
      if (!/exit:1|err=1/.test(nonRoot)) {
        throw new Error('普通用户被允许 kmod-load\n' + nonRoot);
      }
      const sysUi = await send(vm, 'sysmgr services', /boot=/, 20000);
      if (!/boot=/.test(sysUi)) {
        throw new Error('sysmgr 服务表未显示 boot 顺序\n' + sysUi);
      }
      await send(vm, 'service disable netstack', /enabled=false/, 30000);
      await sleep(1500);
      const disabled = await send(vm, 'config svc.netstack.enabled', /= false/, 20000);
      if (!/= false/.test(disabled)) {
        throw new Error('service disable 未持久化 netstack\n' + disabled);
      }
      await send(vm, 'service enable netstack', /enabled=true/, 30000);
      const enabled = await send(vm, 'config svc.netstack.enabled', /= true/, 20000);
      if (!/= true/.test(enabled)) {
        throw new Error('service enable 未恢复 netstack\n' + enabled);
      }

      // Phase 5：外部只读视图（fpm 源/信任根/账号/升级历史）。
      const extView = await send(vm, 'config external --json', /"external_files":/);
      if (!/"local-packages"/.test(extView) || !/"trust_keys":2/.test(extView) || !/"accounts":\[/.test(extView)) {
        throw new Error('config external --json 缺少 fpm/信任根/账号摘要\n' + extView);
      }

      // feature.* 是 svc.*.enabled 的只读派生视图。
      const feat = await send(vm, 'config feature.login --json', /"key":"feature\.login"/);
      if (!/"value":"true"/.test(feat) || !/"writable":false/.test(feat)) {
        throw new Error('feature.login 派生值不符合预期\n' + feat);
      }
      const featWrite = await send(vm, 'config feature.login false; echo exit:$?', /exit:2/);
      if (!/feature\.login/.test(featWrite)) {
        throw new Error('feature.* 写入未被拒绝\n' + featWrite);
      }

      // apply 只说明生效时机，不发送信号。
      const apply = await send(vm, 'config apply --json', /"writes":false/);
      if (!/"reload"/.test(apply)) {
        throw new Error('config apply --json 输出不符合预期\n' + apply);
      }

      // UI 偏好：写入后下次运行生效（写英文，随后立即 reset）。
      await send(vm, 'config ui.language en --json', /"ok":true/);
      const uiEn = await send(vm, 'config ui.language', /= en/);
      if (!/= en/.test(uiEn) || !/line|Config file/.test(uiEn)) {
        throw new Error('ui.language 写入后未读回/未切英文\n' + uiEn);
      }
      await send(vm, 'config --reset ui.language', /ui\.language/);
      const uiAfter = await send(vm, 'config ui.language', /= auto/);
      if (!/= auto/.test(uiAfter)) {
        throw new Error('ui.language 未恢复默认\n' + uiAfter);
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

      // 默认进入全屏 TUI：列表暂存（斜体 + `*`）→ 撤销 → 详情页再暂存 → s 保存。
      // 先写回一行，确保详情页有明确的配置文件/行号可断言。
      await send(vm, 'config fs.case_sensitive false', /case_sensitive = false/);
      const firstTuiMark = vm.serial().length;
      vm.serialSock.write('config\n');
      if (!(await waitTail(vm, firstTuiMark, '\x1b[?1049h', 15000))) {
        throw new Error('config 未进入全屏 TUI（缺少 alternate screen 序列）');
      }
      for (let i = 0; i < 4; i++) {
        vm.serialSock.write('\x1b[B');
        await sleep(150);
      }
      vm.serialSock.write('\r');
      await sleep(300);
      const editFs = async () => {
        const mark = vm.serial().length;
        vm.serialSock.write('e');
        await sleep(300);
        vm.serialSock.write('\x7f'.repeat(5));
        vm.serialSock.write('true');
        await sleep(200);
        vm.serialSock.write('\r');
        if (!(await waitTail(vm, mark, '[y/N]', 8000))) {
          throw new Error('TUI 编辑未出现确认提示');
        }
        vm.serialSock.write('y');
      };
      await editFs();
      // 暂存项必须斜体且带 `*`；此时还没有写文件。
      const stagedMark = vm.serial().length;
      if (!(await waitTail(vm, stagedMark, '\x1b[3m', 8000))) {
        throw new Error('TUI 暂存项未以斜体显示');
      }
      if (!(await waitTail(vm, stagedMark, 'fs.case_sensitive *', 8000))) {
        throw new Error('TUI 暂存项缺少 * 标记');
      }
      vm.serialSock.write('u');
      await sleep(1500);
      // 进入详情页，详情页也必须能编辑。
      const detailMark = vm.serial().length;
      vm.serialSock.write('\r');
      await sleep(400);
      await editFs();
      // 详情页不改变选项，方向键只触发重绘：多刷几帧，避开 [EV] 字节交错。
      for (let i = 0; i < 4; i++) {
        vm.serialSock.write('\x1b[B');
        await sleep(200);
      }
      if (!(await waitTail(vm, detailMark, 'filesystem.conf:1', 8000))) {
        throw new Error('详情页未标明配置文件/行号');
      }
      if (!(await waitTail(vm, detailMark, '\x1b[3m', 8000))) {
        throw new Error('详情页暂存项未以斜体显示');
      }
      vm.serialSock.write('s');
      // 串口上中文与内核事件日志可能按字节交错；用落盘结果做权威断言。
      await sleep(2000);
      vm.serialSock.write('q');
      if (!(await waitSerial(vm, '\x1b[?1049l', 10000))) {
        throw new Error('config 保存后退出未恢复主屏幕');
      }
      const tuiFs = await send(vm, 'config fs.case_sensitive', /= true/);
      if (!/= true/.test(tuiFs)) {
        throw new Error('TUI 详情页编辑未持久化 fs.case_sensitive\n' + tuiFs);
      }
      await send(vm, 'config --reset fs.case_sensitive', /case_sensitive = false/);

      // 鼠标：点击主菜单第 3 行「网络」应直接进入网络页（SGR 鼠标 + 行命中）。
      const mouseTuiMark = vm.serial().length;
      vm.serialSock.write('config\n');
      if (!(await waitTail(vm, mouseTuiMark, '\x1b[?1049h', 15000))) {
        throw new Error('鼠标回归：config 未进入 TUI');
      }
      await sleep(600);
      await vm.mouseMove(absX(cellX(5)), absY(cellY(4)));
      await sleep(150);
      await vm.mouseButton(true);
      await sleep(120);
      await vm.mouseButton(false);
      if (!(await waitSerial(vm, 'net.mode', 8000))) {
        throw new Error('鼠标点击主菜单「网络」未进入网络页');
      }
      // 底栏按钮：网络页菜单里 `q/^C 退出` 从第 50 列开始。
      await vm.mouseMove(absX(cellX(50)), absY(cellY(30)));
      await sleep(120);
      await vm.mouseButton(true);
      await sleep(100);
      await vm.mouseButton(false);
      if (!(await waitSerial(vm, '\x1b[?1049l', 10000))) {
        throw new Error('鼠标点击底栏「q 退出」未退出 TUI');
      }

      // 用户变量写入/读回（登录加载由 login 单元逻辑与历史回归覆盖）。
      await send(vm, 'config --user env.FORMA_CFG_TEST hello --json', /"ok":true/);
      await sleep(800);
      let userEnvSeen = await send(vm, 'config --user env.FORMA_CFG_TEST', /hello/, 30000);
      if (!/hello/.test(userEnvSeen)) {
        userEnvSeen = await send(vm, 'config --user env.FORMA_CFG_TEST', /hello/, 30000);
      }
      if (!/hello/.test(userEnvSeen)) {
        throw new Error('用户变量写入后未读回\n' + userEnvSeen);
      }
      await send(vm, 'config --reset --user env.FORMA_CFG_TEST', /environment\.conf/);

      // 跨用户写入：sudo -u user1 只能写 user1 自己的用户变量。
      const sudoSet = await send(
        vm,
        'sudo -u user1 /Apps/system/config/config --user env.FORMA_USER_TEST hello --json',
        /"ok":true/,
        40000,
      );
      if (!/"ok":true/.test(sudoSet)) {
        throw new Error('sudo -u user1 写入失败\n' + sudoSet);
      }
      const sudoGet = await send(
        vm,
        'sudo -u user1 /Apps/system/config/config --user env.FORMA_USER_TEST',
        /hello/,
        40000,
      );
      if (!/hello/.test(sudoGet)) {
        throw new Error('sudo -u user1 未读回用户变量\n' + sudoGet);
      }
      await send(
        vm,
        'sudo -u user1 /Apps/system/config/config --reset --user env.FORMA_USER_TEST',
        /environment\.conf/,
        40000,
      );

      // Phase 3/4 运行时验收：写入后重启，netstack 读取新地址，sysmgr 跳过
      // 停用服务并按 order 启动。为下一次启动准备配置。
      await send(vm, 'config net.address 10.0.2.99/24 --json', /"ok":true/);
      await send(vm, 'config svc.usbdrv.enabled false --json', /"ok":true/);
      for (const [service, order] of [
        ['devmgr', 10],
        ['usbdrv', 20],
        ['tty', 30],
        ['console', 40],
        ['login', 50],
      ]) {
        const out = await send(
          vm,
          `config svc.${service}.order ${order} --json`,
          /"ok":true/,
          30000,
        );
        if (!/"ok":true/.test(out)) {
          throw new Error(`写入 svc.${service}.order 失败\n` + out);
        }
      }
      noCrash(vm);
      await vm.stop();

      const vm2 = new Vm({
        reuse: false,
        extra: ['-device', 'virtio-net-pci,netdev=n0,disable-legacy=on', '-netdev', 'user,id=n0'],
      });
      try {
        await vm2.start();
        if (!(await waitSerial(vm2, '[sysmgr] disabled usbdrv', 120000))) {
          throw new Error('重启后 sysmgr 未跳过停用的 usbdrv');
        }
        if (!(await waitSerial(vm2, '[netstack] iface mode=static address=10.0.2.99/24', 120000))) {
          throw new Error('重启后 netstack 未读取新的 network.conf');
        }
        // 串口日志会与内核 [EV] 事件按字节交错；用 /sys 的 pid 证明实际启动顺序。
        const ttyOut = await send(vm2, 'cat /sys/tty', /pid=\d+/);
        const consoleOut = await send(vm2, 'cat /sys/console', /pid=\d+/);
        const ttyPid = Number((ttyOut.match(/pid=(\d+)/) || [])[1]);
        const consolePid = Number((consoleOut.match(/pid=(\d+)/) || [])[1]);
        if (!(ttyPid > 0 && consolePid > 0 && ttyPid < consolePid)) {
          throw new Error(
            `sysmgr 未按 order 启动（tty pid=${ttyPid}, console pid=${consolePid}）\n` +
              ttyOut + consoleOut,
          );
        }

        const restore = [
          'config net.address --reset',
          'config --reset svc.usbdrv.enabled',
          'config --reset svc.devmgr.order',
          'config --reset svc.usbdrv.order',
          'config --reset svc.tty.order',
          'config --reset svc.console.order',
          'config --reset svc.login.order',
          'echo restored',
        ].join(' && ');
        // 等 shell 提示符，而不是等命令回显里的 "restored"。
        const restored = await send(vm2, restore, /root@formaos/, 90000);
        if (!/root@formaos/.test(restored)) {
          throw new Error('恢复测试前的网络/服务配置失败\n' + restored);
        }
        noCrash(vm2);
      } finally {
        await vm2.stop();
      }
    } finally {
      await vm.stop();
    }
  },
};
