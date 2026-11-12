// Shell command completion must enumerate the first executable directory in PATH.
//
// 输入走**串口**（tty 的一等输入源），不走 HID send-key：本用例测的是补全
// 逻辑，而 HID 有已知丢键/停摆（0005 §12.69），会让它随机假失败
// （`VGA missing "stdhello"`，其实一个字符都没进 shell）。
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'tools_completion',
  desc: 'Tab completion lists commands from the configured PATH',
  async run() {
    const vm = new Vm();
    await vm.start();
    const ser = () => vm.serial();
    // 打 "st" → 第 1 个 TAB 补公共前缀 → 第 2 个 TAB 列候选。
    let mark = ser().length;
    vm.serialSock.write('st');
    await sleep(500);
    vm.serialSock.write('\t');
    // 第 1 个 TAB 必须有反应（补全前缀），否则说明字节没到 shell。
    for (let i = 0; i < 40 && ser().length === mark; i++) await sleep(100);
    mark = ser().length;
    vm.serialSock.write('\t');
    for (let i = 0; i < 60 && ser().length === mark; i++) await sleep(100);
    await sleep(500);
    const g = await vm.vga();
    noCrash(vm);
    vgaHas(g, 'stdhello');
    vgaHas(g, 'stdtest');
    vgaHas(g, 'stdthread');
    await vm.stop();
  },
};
