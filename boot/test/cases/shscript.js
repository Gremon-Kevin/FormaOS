// 函数 / 脚本 / here-doc / local / trap EXIT 回归。
// 说明:脚本在 shell 进程内按 source 语义执行(子进程禁止 create,
// heredoc 要落临时文件),所以脚本里的 exit 只结束脚本、不退出 shell。
const { Vm, serialHas, noCrash, sleep, assert } = require('../testlib');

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

    // 串口是权威文本源（VGA 在 tty 接管后不再镜像内核控制台输出）。
    const s0 = vm.serial();
    noCrash(vm);
    serialHas(s0, 'hi-ax');
    serialHas(s0, 'who=');
    serialHas(s0, 'f1');
    serialHas(s0, 'f2');
    serialHas(s0, 'if-ok');
    serialHas(s0, 'in-f-Z');
    serialHas(s0, 'script-alpha-1');
    serialHas(s0, 'after-script');
    serialHas(s0, 'hello-heredoc');

    // `exit 0` 必须结束脚本:exit 之后的命令不应执行。
    // 用拼接写法(`AFTER''-EXIT-RAN`)保证断言字符串只可能来自脚本输出,
    // 不会在"输入回显"里出现。
    if (s0.includes('AFTER-EXIT-RAN')) {
      throw new Error('脚本内 exit 未生效(exit 之后的命令被执行了)');
    }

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

    // 4c) 展开时机 / 命令替换 / 算术 / 参数展开
    await run('x=1; echo X=$x');
    await run('echo SUB-$(echo one)-END');
    await run("echo SUB2-$(sh -c 'echo one; echo two')-END");
    await run('echo N$(echo e$(echo s)t)-X');
    await run('echo TICK-`echo ok`-END');
    await run('echo AR=$((1+2*3))');
    await run('unset pv; echo P=${pv:-def}');
    await run('pv=abc; echo L=${#pv}');
    await run('echo Q2=${pv:+yes}');
    await run("eval 'echo EV=$((2+2))'");
    await run('echo after-cli');

    const s1 = vm.serial();
    noCrash(vm);
    serialHas(s1, 'cli-beta-1');
    serialHas(s1, 'dash-c-ok');
    serialHas(s1, 'dash-status=7');
    serialHas(s1, 'stdin-script-ok');
    serialHas(s1, 'sourced-fromsrc');
    serialHas(s1, 'sourced-dot');
    serialHas(s1, 'X=1');
    serialHas(s1, 'SUB-one-END');
    serialHas(s1, 'SUB2-one two-END');
    serialHas(s1, 'Nest-X');
    serialHas(s1, 'TICK-ok-END');
    serialHas(s1, 'AR=7');
    serialHas(s1, 'P=def');
    serialHas(s1, 'L=3');
    serialHas(s1, 'Q2=yes');
    serialHas(s1, 'EV=4');
    serialHas(s1, 'after-cli');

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

    // 8) 内部剪贴板:设置/查看 + Ctrl+Shift+V 粘贴(bracketed paste)
    await run('clipboard set echo PASTE-OK');
    await run('clipboard');
    // 粘贴是异步入队：不能"固定 400/600ms"就发回车和下一行。TCG 忙时
    // tty 可能晚几百 ms 处理 Ctrl+Shift+V，固定 sleep 会让粘贴文本与后面的
    // `echo after-paste` 交错成一行（现场：`echo afPASTE-OK`，after-paste
    // 永远不出现）。这里按串口增量等待"粘贴真的回显了"。
    {
      const mark = vm.serial().length;
      vm.serialSock.write('\x1b[118;6u');
      const t0 = Date.now();
      while (Date.now() - t0 < 8000 && !vm.serial().slice(mark).includes('echo PASTE-OK')) {
        await sleep(50);
      }
    }
    {
      const mark = vm.serial().length;
      vm.serialSock.write('\r');
      let ok = false;
      for (let attempt = 0; attempt < 3 && !ok; attempt++) {
        if (attempt > 0) vm.serialSock.write('\r'); // 粘贴模式下首回车可能被吞
        const t0 = Date.now();
        while (Date.now() - t0 < 4000 && !ok) {
          if (vm.serial().slice(mark).includes('PASTE-OK')) ok = true;
          else await sleep(50);
        }
      }
      if (!ok) {
        // 清掉可能残留的输入行，避免后面的 `echo after-paste` 被拼到同一行。
        vm.serialSock.write('\x03');
        await sleep(200);
      }
    }
    await sleep(200);
    await run('echo after-paste');

    // 9) 剪贴板历史(默认开启;可关闭)
    await run('clipboard set HIST-ONE');
    await run('clipboard set HIST-TWO');
    await run('echo H0=$(clipboard get 0)');
    await run('echo H1=$(clipboard get 1)');
    await run('clipboard history off');
    await run('clipboard history');
    await run('clipboard set HIST-OFF');
    await run('clipboard history on');
    await run('echo HOFF=$(clipboard get 0)');
    await run('clipboard list');

    const s2 = vm.serial();
    noCrash(vm);
    serialHas(s2, 'xyz-def');
    serialHas(s2, 'mark-456');
    serialHas(s2, 'GOT-USR1');
    serialHas(s2, 'GOT-TERM');
    serialHas(s2, 'still-alive');
    serialHas(s2, 'font-ok');
    serialHas(s2, 'PASTE-OK');
    serialHas(s2, 'after-paste');
    serialHas(s2, 'HIST-TWO');
    serialHas(s2, 'HIST-ONE');
    serialHas(s2, 'H0=HIST-TWO');
    serialHas(s2, 'H1=HIST-ONE');
    serialHas(s2, 'HOFF=HIST-TWO');
    serialHas(s2, 'clipboard history: off');
    serialHas(s2, 'clipboard history: on');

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
