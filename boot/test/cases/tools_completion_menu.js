// Tab 补全菜单布局回归:
//   1) 多个候选必须横向排在同一行、用空格隔开(不允许一条一行);
//   2) 候选超过一页时,先显示一页并用 y/n 询问是否全部显示;
//      答 n 立即回到提示符,答 y 打印剩余候选,之后命令仍可执行。
const { Vm, vgaHas, noCrash, sleep, assert } = require('../testlib');

module.exports = {
  name: 'tools_completion_menu',
  desc: 'Tab menu: space-separated columns + y/n for long candidate lists',
  async run() {
    const vm = new Vm();
    await vm.start();
    const ser = () => vm.serial();
    const write = (s) => vm.serialSock.write(s);

    // 等串口增量里出现 needle
    const waitSerial = async (from, needle, ms = 15000) => {
      const end = Date.now() + ms;
      while (Date.now() < end) {
        if (ser().slice(from).includes(needle)) return true;
        await sleep(100);
      }
      return false;
    };

    // 先确认 shell 真的在提示符上
    await vm.line('echo menu-ready');

    // ---- 1) 前缀 "st":两次 Tab 后 std* 三个候选必须同一行 ----
    let mark = ser().length;
    write('st');
    assert(await waitSerial(mark, 'st', 10000), '串口未收到键入回显');
    await sleep(200);
    mark = ser().length;
    write('\t'); // 补公共前缀 "std"
    await sleep(400);
    write('\t'); // 列菜单
    assert(await waitSerial(mark, 'stdhello', 20000), '第二次 Tab 未列出候选');
    await sleep(300);

    const g1 = await vm.vga();
    noCrash(vm);
    vgaHas(g1, 'stdhello');
    vgaHas(g1, 'stdtest');
    vgaHas(g1, 'stdthread');
    const row = g1.rows.find(r => /stdhello stdtest stdthread/.test(r));
    assert(row, 'Tab 菜单应在同一行用单空格分隔多个候选 (stdhello stdtest stdthread),实际:\n' + g1.text);

    // 清掉当前行(菜单里可能插入了公共前缀)
    write('\x15');
    await sleep(300);

    // ---- 2) 空行 Tab:候选多,应询问 y/n;答 n 回到提示符 ----
    mark = ser().length;
    write('\t');
    const askedForList = await waitSerial(mark, '(y/n)', 40000);
    assert(askedForList, '候选超过一页时应询问 y/n,实际:\n' + (await vm.vga()).text);
    write('n');
    await sleep(500);

    // 答 n 后立即能执行命令
    await vm.line('echo menu-n-ok');
    let g2 = await vm.vga();
    noCrash(vm);
    vgaHas(g2, 'menu-n-ok');

    // ---- 3) 再来一次,答 y:打印剩余候选后仍能执行命令 ----
    mark = ser().length;
    write('\t');
    assert(await waitSerial(mark, '(y/n)', 40000), '第二次应再次询问 y/n');
    write('y');
    await sleep(800);

    await vm.line('echo menu-y-ok');
    const g3 = await vm.vga();
    noCrash(vm);
    vgaHas(g3, 'menu-y-ok');

    await vm.stop();
  },
};
