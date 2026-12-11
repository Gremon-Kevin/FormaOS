// config_tools — 工具配置的字段级接口：账号字段写回/读回、信任根只读。
const { Vm, assert, noCrash, sleep } = require('../testlib');

async function send(vm, cmd, re, ms = 25000) {
  const mark = vm.serial().length;
  vm.serialSock.write(cmd + '\n');
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const chunk = vm.serial().slice(mark);
    if (re.test(chunk)) return chunk;
    await sleep(100);
  }
  return vm.serial().slice(mark);
}

const clean = (text) =>
  text
    .split('\n')
    .filter((line) => !line.startsWith('['))
    .join('\n');

module.exports = {
  name: 'config_tools',
  desc: 'config tool：字段级写回/读回（账号）与只读保护（信任根）',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    try {
      for (let i = 0; i < 150; i++) {
        if (vm.serial().includes('root@formaos')) break;
        await sleep(200);
      }
      await sleep(300);
      await send(vm, 'echo ready', /ready/);

      // 1) 字段级写回：账号 gecos → 读回 → 文件核对 → 还原。
      await send(vm, 'config tool accounts set root gecos cfg-smoke-1; echo exit:$?', /exit:0/);
      let got = '';
      for (let i = 0; i < 3; i++) {
        got = clean(await send(vm, 'config tool accounts get root', /gecos/));
        if (/cfg-smoke-1/.test(got)) break;
        await sleep(400);
      }
      assert(/cfg-smoke-1/.test(got), 'get 未读回字段新值\n' + got.slice(-600));
      const disk = clean(await send(vm, 'cat /Config/accounts/passwd', /root:/));
      assert(/cfg-smoke-1/.test(disk), '文件未写入字段新值\n' + disk.slice(-600));
      await send(vm, 'config tool accounts set root gecos root; echo exit:$?', /exit:0/);

      // 2) 信任根：可按 key 列出、可读字段，但写入被拒绝。
      const trust = clean(await send(vm, 'config tool fpm-trust', /forma-runtime/));
      assert(/forma-runtime/.test(trust), '信任根未按 key 列出\n' + trust.slice(-600));
      const role = clean(await send(vm, 'config tool fpm-trust get forma-runtime', /role/));
      assert(/runtime/.test(role), '信任根字段读取失败\n' + role.slice(-600));
      const denied = await send(
        vm,
        'config tool fpm-trust set forma-runtime epoch 9; echo exit:$?',
        /exit:\d/
      );
      assert(/exit:3/.test(denied), '只读信任根竟然允许写入\n' + clean(denied).slice(-600));

      noCrash(vm);
    } finally {
      await vm.stop();
    }
  },
};
