// boot/test/cases/isolation.js — 地址空间隔离验证（阶段 3）
//
// 运行 isotest（两种模式），验证 Ring-3 无法读取内核内存：
//   * `isotest`      → 读内核低半区 0x0010_0000（内核代码基址）
//   * `isotest high` → 读高半区物理窗口 0xFFFF_8000_0010_0000（KERN_PML4[256]）
//
// 两者都应触发 #PF，内核默认动作终止 isotest 进程（不打印 LEAK/SURVIVED），
// 且内核绝不三重错误复位（noCrash：串口无 Triple/cpu_reset）。进程被终止后
// 应回到 shell 提示符 `$`，证明内核在杀掉越权进程后仍正常运行。
const { Vm, serialHas, vgaNotHas, noCrash, sleep, waitScreenOrSerial } = require('../testlib');
module.exports = {
  name: 'isolation',
  desc: 'isotest：ring-3 读内核低/高半区触发 #PF 被终止，内核不复位',
  async run() {
    const vm = new Vm();
    await vm.start();

    // ---- 变体 1：读内核低半区代码地址 ----
    await vm.line('isotest');
    // 等第一次 #PF 的输出真正出现，再注入第二条；否则共享会话里
    // `vm.line` 可能把 `isotest high` 写进第一条命令尚未结束的输入窗口。
    await waitScreenOrSerial(vm, 'isotest: try low @0x00100000', 20000);

    // ---- 变体 2：读高半区物理窗口 ----
    await vm.line('isotest high');
    // 共享会话下二次注入偶发被吞：等不到就再补一次。
    let got_high = false;
    for (let i = 0; i < 20; i++) {
      if (vm.serial().includes('isotest: try high @0xffff800000100000')) {
        got_high = true;
        break;
      }
      await sleep(500);
    }
    if (!got_high) {
      await vm.line('isotest high');
    }

    // 两条命令都在 #PF 后立刻返回提示符；`vm.line` 的提示符计数可能在
    // 第二条的输出到达**之前**就 +1（串口里能看到 `i` + prompt +
    // `sotest high` 交错）。串口是权威文本源，VGA 在 tty 接管后可能不再
    // 镜像内核控制台；这里两者任一出现即视为已执行。
    let g = await vm.vga();
    for (let i = 0; i < 40; i++) {
      g = await vm.vga();
      const s = vm.serial();
      if (s.includes('isotest: try low @0x00100000') &&
          s.includes('isotest: try high @0xffff800000100000')) break;
      if (g.text.includes('isotest: try low @0x00100000') &&
          g.text.includes('isotest: try high @0xffff800000100000')) break;
      await sleep(500);
    }
    noCrash(vm);                                   // 内核未三重错误复位

    // 两次尝试都应打印 try 行（证明程序确实执行到解引用点）
    const s = vm.serial();
    serialHas(s, 'isotest: try low @0x00100000');
    serialHas(s, 'isotest: try high @0xffff800000100000');

    // 隔离生效：绝不出现 LEAK / SURVIVED
    vgaNotHas(g, 'isotest: LEAK');
    vgaNotHas(g, 'isotest: SURVIVED');
    if (s.includes('isotest: LEAK') || s.includes('isotest: SURVIVED')) {
      throw new Error('isotest leaked kernel memory\n' + s);
    }

    // 进程被杀后回到 shell，内核仍存活可交互
    serialHas(s, '@formaos');

    await vm.stop();
  },
};
