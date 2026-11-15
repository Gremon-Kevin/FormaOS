const { Vm, assert, noCrash, waitPrompt, checkAlive } = require('../testlib');

const USER_BASE = 0x0000000100000000n;
const USER_MAX = 0x00007fffffff0000n;
// Eight independent process layouts are enough to catch a deterministic
// allocator while keeping the ordinary regression suite responsive. The full
// 32-run soak remains available through FORMA_ASLR_RUNS.
function configuredRuns(value) {
  const runs = Number.parseInt(value || '8', 10);
  return Number.isSafeInteger(runs) && runs >= 2 && runs <= 32 ? runs : 8;
}

const RUNS = configuredRuns(process.env.FORMA_ASLR_RUNS);
const EXEC_TIMEOUT = 30000;
// Mirrors testlib's TEST_TIMEOUT_SCALE: fork/exec on TCG is slow, so the
// probe-output wait must scale with the rest of the suite.
const scaled = ms => ms * Math.max(1, Number(process.env.FORMA_TEST_TIMEOUT_SCALE || 5));

const LAYOUT_PATTERN = /\[aslr\] m=([0-9a-f]+) s=([0-9a-f]+) a=([0-9a-f]+)/ig;

function layoutsIn(screen) {
  return [...screen.text.matchAll(LAYOUT_PATTERN)];
}

function parseLayout(screen) {
  // The console snapshot includes a serial tail, so earlier probe lines can
  // remain visible. The last record is the result from the current command.
  const match = layoutsIn(screen).at(-1);
  if (!match) throw new Error(`ASLR probe output missing\n--- VGA ---\n${screen.text}`);
  return match.slice(1).map(value => BigInt(`0x${value}`));
}

async function waitForNextLayout(vm, previousCount, timeout = EXEC_TIMEOUT) {
  const deadline = Date.now() + scaled(timeout);
  while (Date.now() < deadline) {
    // QEMU 退出（host abort / 三重错误）时不要空等到超时：直接带 stderr
    // 和串口尾部失败，否则只能看到"等待探针结果超时"这种误导性信息。
    checkAlive(vm);
    const screen = await vm.vga();
    if (layoutsIn(screen).length > previousCount) return screen;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  const screen = await vm.vga();
  throw new Error(`timeout waiting for a new ASLR probe result\n--- VGA ---\n${screen.text}\n--- SERIAL ---\n${vm.serial()}`);
}

module.exports = {
  name: 'aslr',
  desc: `${RUNS} runs: PIE image, initial stack, and anonymous mmap use distinct randomized user layouts`,
  async run() {
    const vm = new Vm();
    await vm.start();
    // 只看本次用例开始之后的串口（避免同 VM 里更早的探针输出污染）
    const crashMark = vm.mark();
    const observed = [new Set(), new Set(), new Set()];

    for (let run = 0; run < RUNS; run++) {
      const before = await vm.vga();
      const previousCount = layoutsIn(before).length;
      await vm.line('aslrprobe', { wait: false });
      const screen = await waitForNextLayout(vm, previousCount);
      const layout = parseLayout(screen);
      await waitPrompt(vm, EXEC_TIMEOUT);
      for (let index = 0; index < layout.length; index++) {
        assert(layout[index] >= USER_BASE && layout[index] < USER_MAX,
          `layout address outside user range: ${layout[index].toString(16)}`);
        observed[index].add(layout[index].toString(16));
      }
    }

    for (const values of observed) {
      assert(values.size >= 2, `ASLR layout did not vary across ${RUNS} runs`);
    }
    noCrash(vm, crashMark);
    await vm.stop();
  },
};
