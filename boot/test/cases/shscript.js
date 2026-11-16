// 函数 / 脚本 / here-doc / local / trap EXIT 回归。
// 说明:脚本在 shell 进程内按 source 语义执行(子进程禁止 create,
// heredoc 要落临时文件),所以脚本里的 exit 只结束脚本、不退出 shell。
const { Vm, vgaHas, noCrash, sleep, assert } = require('../testlib');

module.exports = {
  name: 'shscript',
  desc: 'shell functions/scripts/here-doc/local/trap EXIT',
  async run() {
    const vm = new Vm();
    await vm.start();
    const run = (c) => vm.line(c);

    // 1) 交互单行函数 + 位置参数 + local 作用域
    await run('greet() { local who=$1; echo hi-$who; }');
    await run('greet ax');
    await run('echo who=$who');

    // 2) 交互块
    await run('for i in 1 2; do echo f$i; done');
    await run('if true; then echo if-ok; fi');

    // 3) 脚本文件:函数定义 + local + 位置参数 + exit 只结束脚本
    await run("echo 'f() { local x=$1; echo in-f-$x; }' > /State/t.sh");
    await run("echo 'f Z' >> /State/t.sh");
    await run("echo 'echo script-$1-$#' >> /State/t.sh");
    await run("echo 'exit 0' >> /State/t.sh");
    await run("echo 'echo AFTER''-EXIT-RAN' >> /State/t.sh");
    await run('chmod 755 /State/t.sh');
    await run('/State/t.sh alpha');
    await run('echo after-script');

    // 4) here-doc(脚本内)
    await run("echo 'cat <<EOF' > /State/h.sh");
    await run("echo 'hello-heredoc' >> /State/h.sh");
    await run("echo 'EOF' >> /State/h.sh");
    await run('chmod 755 /State/h.sh');
    await run('/State/h.sh');

    // 4b) 非交互入口:`sh script.sh args` / `sh -c` / `sh < file`
    await run("echo 'echo cli-$1-$#' > /State/cli.sh");
    await run('chmod 755 /State/cli.sh');
    await run('sh /State/cli.sh beta');
    await run("sh -c 'echo dash-c-ok'");
    await run("sh -c 'exit 7'");
    await run('echo dash-status=$?');
    await run("echo 'echo stdin-script-ok' > /State/stdin.sh");
    await run('sh < /State/stdin.sh');
    await run("echo 'echo sourced-$1' > /State/src.sh");
    await run('source /State/src.sh fromsrc');
    await run('. /State/src.sh dot');
    await run('echo after-cli');

    const g1 = await vm.vga();
    noCrash(vm);
    vgaHas(g1, 'hi-ax');
    vgaHas(g1, 'who=');
    vgaHas(g1, 'f1');
    vgaHas(g1, 'f2');
    vgaHas(g1, 'if-ok');
    vgaHas(g1, 'in-f-Z');
    vgaHas(g1, 'script-alpha-1');
    vgaHas(g1, 'after-script');
    vgaHas(g1, 'hello-heredoc');
    vgaHas(g1, 'cli-beta-1');
    vgaHas(g1, 'dash-c-ok');
    vgaHas(g1, 'dash-status=7');
    vgaHas(g1, 'stdin-script-ok');
    vgaHas(g1, 'sourced-fromsrc');
    vgaHas(g1, 'sourced-dot');
    vgaHas(g1, 'after-cli');

    // `exit 0` 必须结束脚本:exit 之后的命令不应执行。
    // 用拼接写法(`AFTER''-EXIT-RAN`)保证断言字符串只可能来自脚本输出,
    // 不会在"输入回显"里出现。
    if (g1.text.includes('AFTER-EXIT-RAN')) {
      throw new Error('脚本内 exit 未生效(exit 之后的命令被执行了)');
    }

    // 5) 历史修饰符:`^old^new` 与 `!!:s/old/new/`
    await run('echo abc-def');
    await run('^abc^xyz^');
    await run('echo mark-123');
    await run('!!:s/123/456/');

    // 6) 信号 trap:$$ 展开 + kill -SIG 自投递,动作在读键检查点执行
    await run("trap 'echo GOT-USR1' USR1");
    await run('kill -USR1 $$');
    await run("trap 'echo GOT-TERM' TERM");
    await run('kill -TERM $$');
    await run('echo still-alive');
    await run('trap - TERM');

    // 7) 运行时字号(OSC 50 由 tty/fbconsole 处理)
    await run('fontsize 1');
    await run('fontsize 0');
    await run('echo font-ok');

    const g2 = await vm.vga();
    noCrash(vm);
    vgaHas(g2, 'xyz-def');
    vgaHas(g2, 'mark-456');
    vgaHas(g2, 'GOT-USR1');
    vgaHas(g2, 'GOT-TERM');
    vgaHas(g2, 'still-alive');
    vgaHas(g2, 'font-ok');

    // 6) trap EXIT:注册后退出,串口必须出现 trap 输出(拼接保证不靠回显)
    await run("trap 'echo TRAP-''RAN' EXIT");
    vm.serialSock.write('exit\n');
    let ok = false;
    for (let i = 0; i < 60; i++) {
      if (vm.serial().includes('TRAP-RAN')) {
        ok = true;
        break;
      }
      await sleep(100);
    }
    assert(ok, 'EXIT trap 未执行');
    await vm.stop();
  },
};
