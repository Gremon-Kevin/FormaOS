// boot/test/testlib.js — 统一 QEMU 测试驱动库（x86_64）
//
// 后续所有阶段测试（syscall_abi / signal / isolation / smp / 压力测试）都基于本库。
// 能力：
//   * 用 qemu-system-x86_64 无头启动 disk.img（可配 -smp / 额外 args）
//   * 串口写入日志文件（-serial file:）— 捕获内核异常/panic 转储 + 崩溃检测
//   * QMP 连接：pmemsave 抓 VGA 文本、send-key 注入按键、human-monitor-command
//   * 断言：VGA 文本含/不含、串口含/不含、无三重错误复位
//
// 设计原则：串口最可靠（不受 CR3/VGA 状态影响），VGA 抓帧验证正常运行状态。

'use strict';
const { spawn } = require('child_process');
const net  = require('net');
const fs   = require('fs');
const path = require('path');

const QEMU = process.env.QEMU || 'qemu-system-x86_64';
const ROOT = path.resolve(__dirname, '..', '..');
// Dynamic ELF loading and the first filesystem access are currently slow on
// the emulated target. Keep one tunable multiplier so tests do not confuse
// slow progress with a hung VM; set FORMA_TEST_TIMEOUT_SCALE=1 for profiling.
const TEST_TIMEOUT_SCALE = Math.max(1, Number(process.env.FORMA_TEST_TIMEOUT_SCALE ?? 2));
const testTimeout = timeout => Math.ceil(timeout * TEST_TIMEOUT_SCALE);
// 串口静默看门狗：默认 30s。停摆（不再有任何输出）是最常见的失败形态，
// 与其等各用例自己的 60~300s 超时，不如在静默 30s 时立刻判失败并打印
// 最后的 VGA/串口场景。FORMA_TEST_STALL=0 可关闭，或设为其它秒数。
const STALL_SECONDS = Math.max(0, Number(process.env.FORMA_TEST_STALL ?? 30));
const UEFI_DIR = path.join(ROOT, 'boot', 'loader');
// 允许测试运行器给每个用例指定**独立的 ESP 副本**：QEMU 用 `fat:rw:` 直接写
// 这个目录，VM 被强杀时可能留下半写状态，导致下一台机器卡在引导（实测
// "第二个 VM 登录失败"）。独立副本把这个状态彻底隔离。
const ESP = process.env.FORMA_TEST_ESP || path.join(UEFI_DIR, 'esp');
const OVMF = path.join(ROOT, 'third_party', 'ovmf', 'OVMF.fd');
const ESP_QEMU = ESP.replace(/\\/g, '/');

// 引导目标(GUI/TTY/VGA):loader 读 ESP 上 EFI/FormaOS/config.toml 的
// [boot] default。测试默认 tty(文本用例看的是 framebuffer console 渲染),
// GUI 用例显式 opts.target='gui'。每个目标一份 ESP 副本,避免互相写脏。
const ESP_BY_TARGET = new Map();
function espForTarget(target) {
  if (!target) return ESP;
  if (ESP_BY_TARGET.has(target)) return ESP_BY_TARGET.get(target);
  const dst = path.join(__dirname, `.esp-${target}-${process.pid}`);
  fs.rmSync(dst, { recursive: true, force: true });
  fs.cpSync(ESP, dst, { recursive: true });
  const cfgDir = path.join(dst, 'EFI', 'FormaOS');
  fs.mkdirSync(cfgDir, { recursive: true });
  fs.writeFileSync(
    path.join(cfgDir, 'config.toml'),
    `[display]\nresolution = "1920x1080"\n\n[lang]\ncode = "zh"\n\n` +
      `[boot]\ndefault = "${target}"\nmenu_timeout_ms = 0\n\n[input]\nmouse_divisor = 4\n`,
  );
  ESP_BY_TARGET.set(target, dst);
  return dst;
}

const sleep = ms => new Promise(r => setTimeout(r, ms));
const SESSION_VMS = new Map();

function timeoutError(label, vm) {
  const serial = vm.serial();
  return new Error(`timeout waiting for ${label}\n--- VGA ---\n${vm._lastVga?.text || '(unavailable)'}\n--- SERIAL ---\n${serial}`);
}

/// 串口静默超过阈值：打印最后场景（VGA + 串口尾部）并标记 isStall，
/// 让 run_tests.js 不把它当成可重试的登录环境抖动。
function stallError(vm) {
  const tail = vm.serial()
    .replace(/\x1b\[[0-?]*[ -\/]*[@-~]/g, '')
    .replace(/\r/g, '')
    .split('\n')
    .slice(-120)
    .join('\n');
  const regs = Array.isArray(vm.stallRegs)
    ? vm.stallRegs.map((r, i) => `--- CPU ${i} ---\n${r}`).join('\n')
    : '';
  const e = new Error(
    `串口静默超过 ${STALL_SECONDS}s（判定为停摆）` +
    `\n--- VGA ---\n${vm._lastVga?.text || '(unavailable)'}` +
    `\n--- REGISTERS ---\n${regs || '(unavailable)'}` +
    `\n--- SERIAL TAIL ---\n${tail}`
  );
  e.isStall = true;
  return e;
}

function checkStall(vm) {
  if (vm && vm.stalled) throw stallError(vm);
}

/// QEMU 已经退出：不要继续等各用例自己的 60~750s 超时，立刻失败并
/// 打印 QEMU stderr + 串口尾部（常见于启动失败/三重错误）。
function checkAlive(vm) {
  if (!vm || !vm.exited || !vm.exited()) return;
  const tail = vm.serial()
    .replace(/\r/g, '')
    .split('\n')
    .slice(-120)
    .join('\n');
  throw new Error(
    `QEMU 已退出（code=${vm.proc?.exitCode} signal=${vm.proc?.signalCode}）` +
    `\n--- QEMU STDERR ---\n${vm.stderr || '(empty)'}` +
    `\n--- SERIAL TAIL ---\n${tail}`
  );
}

function checkVm(vm) {
  checkStall(vm);
  checkAlive(vm);
}

function containsScreenText(screen, needle) {
  if (screen.text.includes(needle)) return true;
  const compact = text => text.replace(/\s+/g, ' ').trim();
  return compact(screen.text).includes(compact(needle));
}

async function waitScreen(vm, needle, timeout = 12000) {
  const deadline = Date.now() + testTimeout(timeout);
  while (Date.now() < deadline) {
    checkVm(vm);
    const screen = await vm.vga();
    vm._lastVga = screen;
    if (containsScreenText(screen, needle)) return screen;
    await sleep(100);
  }
  throw timeoutError(`screen text ${JSON.stringify(needle)}`, vm);
}

// 串口优先的文本等待（登录提示这类"一定会在串口出现"的里程碑）。
//
// 只用 `waitScreen` 是危险的：`vm.vga()` 是 8MB pmemsave，而且 TTF 控制台
// 接管后 B8000 文本面可能没有内容 —— 实测 `bootprobe` 因此偶发 750s 假
// 超时（VGA 空白，串口里明明已经有 "FormaOS login:"）。串口是权威文本源
// 且零成本，VGA 只在串口没命中时低频兜底（每 1s 一次）。
async function waitScreenOrSerial(vm, needle, timeout = 12000) {
  const deadline = Date.now() + testTimeout(timeout);
  let lastVgaCheck = 0;
  while (Date.now() < deadline) {
    checkVm(vm);
    if (vm.serial().includes(needle)) return vm._lastVga;
    if (Date.now() - lastVgaCheck >= 1000) {
      lastVgaCheck = Date.now();
      try {
        const screen = await vm.vga();
        vm._lastVga = screen;
        if (screen.text.includes(needle)) return screen;
      } catch {}
    }
    await sleep(100);
  }
  throw timeoutError(`screen/serial text ${JSON.stringify(needle)}`, vm);
}

// 控制台异步噪声:动态链接器每次 launcher 都会印一行契约标记
// (`[dynlinker] launch closure: PASS`,closure.js 断言依赖它)。后台作业
// (`sleep 1 &`)启动时这行会落在提示符**同一行**末尾,把提示符挤到行中间,
// 提示符判定就假超时——shfeat 的 `sleep 1 &` 之后必挂就是这个(可复现)。
// 判提示符前先剥掉这类已知噪声,内容断言(closure.js 等)仍然看原文。
function stripConsoleNoise(row) {
  return row
    // 实时语法高亮/提示符会产生 SGR/CSI 序列;回显比对与提示符判定都只看
    // 可见文本,先把 ANSI 转义剥掉(否则 echoSeen 会被颜色码打断)。
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')
    .replace(/\[dynlinker\] launch closure: (PASS|unavailable)/g, '')
    .replace(/\[dynlinker\] namespace: UNTRUSTED/g, '')
    .replace(/\s+$/, '');
}

/// 这一行是否是提示符行。
///
/// 两种形态都要认：
///   * plain：行尾 `$` / `#`（旧 sh）；
///   * Powerline（**当前默认**）：`user@host   <cwd> ` 两段色块，结尾是
///     `\x1b[0m `，**没有 `$`/`#`**。
///
/// 旧实现只认 `$`/`#`，而 `sh` 默认已经是 Powerline，于是 `waitPrompt`
/// 永远等不到提示符：`vm.line()` 每条命令都要靠 20s 后的 Ctrl-C + 重发，
/// 单条命令就烧掉 250s（实测 `asynctest` 在 guest 已经打出 `ALL GREEN` 的
/// 情况下仍被判 FAIL，见 0005 §12.63）。这里把 Powerline 形态补上，且要求
/// **整行只有提示符本身**（提示符 + 已输入命令的那种行不算），避免命令
/// 一敲下去就误判"已回到提示符"。
function isPromptLine(row) {
  // sh 现在所有提示符都以 # / $ 结尾(plain 或彩色分段),先剥 ANSI,
  // 再剥掉偶尔粘在提示符尾部的 `[usbdrv] beat…` 一类标签噪声。
  // 注意:输入行实时高亮后,命令行回显末尾会带 \x1b[0m,不能再把
  // "含 @ 且末尾有 reset" 当提示符判据——那会把正在输入/刚执行的行
  // 误判成已回到提示符。
  const clean = stripConsoleNoise(row).replace(/\s*\[[A-Za-z][^\]]*\].*$/, '');
  return /[$#]\s*$/.test(clean);
}

function hasPrompt(screen) {
  // 兼容 $ / # 结尾（plain）与 Powerline 两种提示符。
  return screen.rows.some(row => isPromptLine(row));
}

function promptCount(screen) {
  return screen.rows.reduce((count, row) => count + (isPromptLine(row) ? 1 : 0), 0);
}

function serialPromptCount(serial) {
  // 提示符特征计数。兼容三种格式:
  //   旧: user:group [cwd]$   → "]$"
  //   新: user@host:cwd$ / #  → " $ " / "# " 行尾(避开 [S] 打点行)
  //   Powerline(默认): `\x1b[44;97m user@host \x1b[…m   cwd \x1b[0m `
  return serial
    .replace(/\r/g, '')
    .split('\n')
    .reduce((count, line) => {
      const clean = stripConsoleNoise(line);
      if (isPromptLine(line) || clean.includes(']$') || /(#|\$)\s*$/.test(clean.trimEnd())) count += 1;
      return count;
    }, 0);
}

// 命令是否已被回显（输入到位的判据）。tty 逐字符回显，且 dynlinker 横幅
// 可能插在回显中间（"sle[dyeplinker]…ep 1 &"）。
//
// 判据必须比**整行**：只比前 10 个字符时，"行被截断"（HID 中途丢键，实测
// 停在 `... wc -l < /`）会被当成"已回显"，随后整行又追加到残行后面 → 变成
// 永远执行不了的垃圾行，最后以 300s 假超时收场。
// 噪声按**固定短语**剥离（不能按 `[dynlinker][^\n]*` 剥：那会把横幅后面的
// 回显一起吃掉，反而制造假阴性）。
async function echoSeen(vm, mark, str, ms) {
  const needle = str.replace(/\s+/g, '');
  if (!needle) return true;
  const end = Date.now() + ms;
  while (Date.now() < end) {
    checkVm(vm);
    const s = stripConsoleNoise(vm.serial().slice(mark)).replace(/\[dynlinker\][^\n]*$/gm, '')
      .replace(/\s+/g, '');
    if (s.includes(needle)) return true;
    await sleep(100);
  }
  return false;
}

async function waitPrompt(vm, timeout = 12000, previous = null) {
  const deadline = Date.now() + testTimeout(timeout);
  // 控制台/会话偶发卡住（命令回显了、但既不输出也不回提示符；屏幕（VGA）
  // 其实是活的）。以前这里会死等到 300s×2，一次卡住就烧掉 10 分钟。
  // 现在：超过 ~20s 就发一次 Ctrl-C 尝试中断前景命令，再等 ~10s；
  // 提示符回来就继续（会话保住），回不来才失败——失败也是"快失败"。
  const intrAt = Date.now() + testTimeout(20000);
  let intrSent = false;
  // `line(wait=true)` 不再每条命令都抓 VGA 基线（pmemsave 会暂停 vCPU），
  // 此时 previous.rows 是 undefined。没有基线就不能用 VGA 兜底：串口缓冲里
  // 早就有一个旧提示符，promptCount>0 会让命令刚发出就"判定完成"（实测
  // hello 136ms 就返回，输出还没开始）。有基线才启用兜底。
  const previousPrompts = previous && typeof previous === 'object' && Array.isArray(previous.rows)
    ? promptCount(previous)
    : -1;
  const previousSerialPrompts = previous && typeof previous.serial === 'string'
    ? serialPromptCount(previous.serial)
    : -1;
  // 基线串口快照的**长度**：判提示符只看"这条命令新增的输出"。
  //
  // 以前比的是全量缓冲的提示符计数，而基线快照几乎总停在提示符行尾：
  // 下一条命令的回显会把那一行破坏掉（计数 N→N-1），新提示符回来后只
  // 回到 N —— **永远不可能 > N**，于是每条命令都得靠 VGA 兜底才不超时；
  // 一旦 VGA 快照不及时（pmemsave 暂停 vCPU、tty 未 blit），就假超时。
  // 实测量化（`sleep 1 &`）：count 1 → 0 → 1，全程没有 >1。
  const serialBase = previous && typeof previous.serial === 'string' ? previous.serial.length : -1;
  let lastVgaCheck = 0;
  while (Date.now() < deadline) {
    checkVm(vm);
    // 直接调用 waitPrompt(vm, timeout)（无 previous 基线，如 smp 用例）：
    // 没有基线时上面的"增量"判据全部不可用，这里退化为"串口里已经出现
    // 提示符"。否则会永远等到超时（实测 smp 用例 20s 假超时）。
    if (previous == null && serialPromptCount(vm.serial()) > 0) {
      const screen = vm.serialScreen();
      vm._lastVga = screen;
      return screen;
    }
    if (serialBase >= 0 && serialPromptCount(vm.serial().slice(serialBase)) > 0) {
      // 串口已确认提示符：不要再做 pmemsave。QEMU 11.0.3 的 TCG pmemsave
      // 偶发触发 `bql_lock_impl` 断言（host abort），命令越多命中率越高。
      const screen = vm.serialScreen();
      vm._lastVga = screen;
      return screen;
    }
    if (previousSerialPrompts >= 0 && serialPromptCount(vm.serial()) > previousSerialPrompts) {
      const screen = vm.serialScreen();
      vm._lastVga = screen;
      return screen;
    }
    // VGA 兜底：每 500ms 才抓一次（给"提示符只在 B8000 上"的历史路径留活口）。
    // 只有拿到过基线时才比较，否则旧提示符会造成假完成。
    if (previousPrompts >= 0 && Date.now() - lastVgaCheck >= 500) {
      lastVgaCheck = Date.now();
      const screen = await vm.vga();
      vm._lastVga = screen;
      if (promptCount(screen) > previousPrompts) return screen;
      if (previous && typeof previous.text === 'string' && screen.text !== previous.text && lastLineIsPrompt(screen)) return screen;
    }
    // 超过 ~20s 没提示符：发一次 Ctrl-C 打断卡住的前景命令（会话自愈），
    // 之后再不来就快失败——不再干等 300s。
    if (!intrSent && Date.now() >= intrAt) {
      intrSent = true;
      try {
        if (vm.inputMode === 'serial') vm.serialSock.write('\x03');
        else await vm.key('ctrl+c');
      } catch {}
    }
    await sleep(100);
  }
  throw timeoutError('shell prompt', vm);
}

/// 最后一条非空行是否以提示符结尾($ 或 #)。
function lastLineIsPrompt(screen) {
  for (let i = screen.rows.length - 1; i >= 0; i--) {
    if (screen.rows[i].trim() === '') continue;
    return isPromptLine(screen.rows[i]);
  }
  return false;
}

async function waitVgaChange(vm, previous, timeout = 12000) {
  const deadline = Date.now() + testTimeout(timeout);
  while (Date.now() < deadline) {
    checkVm(vm);
    const screen = await vm.vga();
    vm._lastVga = screen;
    if (screen.text !== previous) return screen;
    await sleep(100);
  }
  throw timeoutError('VGA change', vm);
}
const send  = (s, o) => s.write(JSON.stringify(o) + '\n');

// Reserve an ephemeral loopback port immediately before spawning QEMU. This
// avoids collisions between independent test processes that used to share a
// predictable incrementing port range.
function reserveQmpPort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = address && typeof address === 'object' ? address.port : 0;
      server.close(error => error ? reject(error) : resolve(port));
    });
  });
}

/// 同时预留两个互不相同的空闲端口(QMP + 串口),避免两次单独预留
/// 拿到同一个端口。
async function reserveTwoPorts() {
  for (let i = 0; i < 20; i++) {
    const a = await reserveQmpPort();
    const b = await reserveQmpPort();
    if (a !== b && a !== 0 && b !== 0) return [a, b];
  }
  throw new Error('unable to reserve two distinct loopback ports');
}

let PORT_SEQ = 55700 + Math.floor(Math.random() * 200);
const ACTIVE_VMS = new Set();

// 字符 → QEMU qcode 映射，用于所有回归测试。
const KEYMAP = {
  ' ': 'spc', '\n': 'ret', '\t': 'tab', '/': 'slash', '.': 'dot', '-': 'minus',
  '|': 'shift+backslash', '>': 'shift+dot', '<': 'shift+comma',
  ',': 'comma', ':': 'shift+semicolon', ';': 'semicolon',
  '=': 'equal', '_': 'shift+minus', '\\': 'backslash',
  '*': 'shift+8', '+': 'shift+equal', '!': 'shift+1', '?': 'shift+slash',
  '"': 'shift+apostrophe', "'": 'apostrophe',
  '&': 'shift+7', '~': 'shift+grave_accent', '`': 'grave_accent',
  '@': 'shift+2', '#': 'shift+3', '$': 'shift+4', '%': 'shift+5',
  '^': 'shift+6', '(': 'shift+9', ')': 'shift+0',
  '{': 'shift+bracket_left', '}': 'shift+bracket_right',
  '[': 'bracket_left', ']': 'bracket_right',
};
function keysFor(ch) {
  if (ch >= 'a' && ch <= 'z') return [ch];
  if (ch >= 'A' && ch <= 'Z') return ['shift+' + ch.toLowerCase()];
  if (ch >= '0' && ch <= '9') return [ch];
  if (KEYMAP[ch]) return [KEYMAP[ch]];
  return null;
}

// KEYMAP 的逆表：qcode 组合 → 要写进串口的字符。`type()` 先经 keysFor()
// 把字符变成 qcode（如空格 → 'spc'），所以串口路径必须能反查回来，
// 否则空格、标点、大写字母会退到 QMP send-key，和串口输入混用而丢键
// （实测 editor 里 "hello world" 变成 "helloworld"）。
const SERIAL_FROM_QCODE = {};
for (const [ch, code] of Object.entries(KEYMAP)) SERIAL_FROM_QCODE[code] = ch;

/// 把组合键/字符翻译成串口字节（tty 的 stdin 行规程接受同样的控制字符）。
/// 返回 null = 无法用串口表达（调用方回退 QMP send-key）。
function comboToBytes(combo) {
  if (combo === 'ret' || combo === 'return' || combo === 'enter') return '\n';
  if (combo === 'esc' || combo === 'escape') return '\x1b';
  if (combo === 'tab') return '\t';
  if (combo === 'backspace') return '\x7f';
  if (combo === 'space') return ' ';
  if (combo === 'del' || combo === 'delete') return '\x1b[3~';
  const ctrl = combo.match(/^ctrl\+([a-z])$/i);
  if (ctrl) {
    return String.fromCharCode(ctrl[1].toUpperCase().charCodeAt(0) & 0x1f);
  }
  // Ctrl+方向键（CSI 1;5C/D）：内核键盘解码器对 ctrl+arrow 的输出。
  if (combo === 'ctrl+right') return '\x1b[1;5C';
  if (combo === 'ctrl+left') return '\x1b[1;5D';
  if (combo.length === 1) return combo;
  if (SERIAL_FROM_QCODE[combo] !== undefined) return SERIAL_FROM_QCODE[combo];
  const shift = combo.match(/^shift\+([a-z])$/);
  if (shift) return shift[1].toUpperCase();
  return null;
}

function connectRetry(port, maxTries = 40) {
  return new Promise((resolve, reject) => {
    let tries = 0;
    const tryOnce = () => {
      const s = net.connect(port, '127.0.0.1');
      s.once('connect', () => { s.on('error', () => {}); resolve(s); });
      s.once('error', () => {
        s.destroy();
        if (++tries > maxTries) return reject(new Error('QMP connect failed'));
        setTimeout(tryOnce, 250);
      });
    };
    tryOnce();
  });
}

// 默认 vCPU 数:4(TCG MTTCG)。单 vCPU 下内核对任一阻塞都会串行化整机
// (实测 login 墙钟 77s → 4 vCPU 25s)。此前 4 vCPU 偶发 init 写 RedoxFS
// 目录项时 #PF,根因是内核堆 expansion 块的物理前缀错位(align>16 时
// dealloc 用垃圾 phys 回写 PMM 空闲链),已在 heap.rs 修复并加启动自检。
// 默认 SMP=2。
//
// 0005 §12.9 记录：smp>=3 时仍有一类**未定位**的启动期内存破坏（约 25%
// 的启动会出现 iretq 弹 0x800a 类残值，或服务启动阶段静默卡死）。已修掉
// 主因（内核栈在使用中被 free，见 881fac1），但残余写者未找到；smp=1/2
// 在多批采样里稳定通过。默认收到 2，是为了让主线与 CI 保持可用；要复现
// 议题本身，用 FORMA_QEMU_SMP=3/4 显式覆盖。
// 需要最小并发诊断时用 FORMA_QEMU_SMP=1 覆盖。
function defaultSmp() {
    const n = Number(process.env.FORMA_QEMU_SMP);
    return Number.isInteger(n) && n > 0 ? n : 2;
}

// 一个受控的 QEMU 实例
class Vm {
  constructor(opts = {}) {
    this.disk    = opts.disk || process.env.FORMA_TEST_DISK || path.join(ROOT, 'disk.img');
    this.smp     = opts.smp || defaultSmp();
    this.mem     = opts.mem || process.env.FORMA_QEMU_MEM || '256M';
    this.extra   = opts.extra || [];
    // 可选 QEMU 事件日志（`-d int,cpu_reset`）：guest 若 triple fault，
    // 串口会戛然而止且看不到任何东西，只有 QEMU 日志能说明"最后一条异常"。
    // 用法：FORMA_QEMU_DEBUG=int,cpu_reset
    this.debugLog = null;
    if (process.env.FORMA_QEMU_DEBUG) {
      this.debugLog = path.join(__dirname, `_qemu_${process.pid}.log`).replace(/\\/g, '/');
      this.extra = [...this.extra, '-d', process.env.FORMA_QEMU_DEBUG, '-D', this.debugLog];
    }
    /// 是否挂数据盘 fixture（data.img / data2.img）。**只有 volumes 用例需要**：
    /// 这两个文件一旦存在，旧逻辑会让所有用例的 VM 都多挂两块盘，启动与块 IO
    /// 时序整体偏移（shfeat 等交互用例因此从稳定通过变成偶发 350s 超时）。
    this.dataDisks = opts.dataDisks === true;
    this.authenticate = opts.authenticate !== false;
    this.reuse = opts.reuse !== false;
    /// 引导目标:见 espForTarget()。默认 tty。
    this.target = opts.target || process.env.FORMA_TEST_TARGET || 'tty';
    /// 3D 面 opt-in：`gpu:'venus'`（或 FORMA_QEMU_GPU=venus）把 `-vga std`
    /// 换成 `virtio-gpu-gl-pci + egl-headless,gl=on`。默认不挂，既有用例零影响。
    this.gpu = opts.gpu || process.env.FORMA_QEMU_GPU || '';
    this.esp = espForTarget(this.target);
    this.port    = PORT_SEQ++;
    this.serialF = path.join(__dirname, `_serial_${this.port}.log`).replace(/\\/g, '/');
    this.pmemN   = 0;
    this.proc    = null;
    this.sock    = null;
    this.started = false;
    this.authenticated = false;
    /// 输入通路：'hid'（QEMU send-key → xHCI，默认）或 'serial'（tty 的
    /// stdin，仅作 HID 楔死时的会话级降级）。
    /// 默认必须是 HID：串口通道一旦被 tty 判成 EOF/HUP（`stdin_open=false`）
    /// 就会被永久忽略，用串口当默认会让整串命令静默丢失（实测 shfeat 745s
    /// 全超时）。键盘通路本身由 kbd2/cjk 用 vm.type/vm.key 直接覆盖。
    // `line()` 的命令注入默认走**串口**（tty 的一等输入源）。HID
    // (send-key→xHCI→usbdrv) 有已知的整体停摆/丢字符（0005 §12.30/§12.35），
    // 会让任意用例随机假超时——全量回归里"VGA missing/串口超时"大部分是这条
    // 链而不是被测功能。专门测 HID 的用例（kbd2/cjk）用 vm.type/vm.key 注入，
    // 不经过这里；需要按 HID 跑 line() 时设 FORMA_TEST_INPUT=hid。
    this.inputMode = process.env.FORMA_TEST_INPUT === 'hid' ? 'hid' : 'serial';
    this._lastVga = null;
    const sessionKey = JSON.stringify({ disk: this.disk, smp: this.smp, mem: this.mem, extra: this.extra, auth: this.authenticate, gpu: this.gpu });
    if (this.reuse && SESSION_VMS.has(sessionKey)) return SESSION_VMS.get(sessionKey);
    this.sessionKey = sessionKey;
    if (this.reuse) SESSION_VMS.set(sessionKey, this);
    ACTIVE_VMS.add(this);
    try { fs.unlinkSync(this.serialF); } catch {}
  }

  async start() {
    if (this.started) return;
    [this.port, this.serialPort] = await reserveTwoPorts();
    this.serialF = path.join(__dirname, `_serial_${this.port}.log`).replace(/\\/g, '/');
    try { fs.unlinkSync(this.serialF); } catch {}
    // P2 FAT 测试盘重置:每轮从未格式化状态开始(sparse truncate 到 64MB 空)。
    const d2 = path.join(__dirname, 'fixtures', 'data2.img');
    if (fs.existsSync(d2)) {
      fs.truncateSync(d2, 0);
      fs.truncateSync(d2, 256 * 1024 * 1024);
    }
    // 数据盘 fixture 由需要它们的用例（volumes）在 new Vm() 之前显式创建，
    // 见 ensureVolumeFixtures()。不能在这里无条件创建：那会让**所有**用例
    // 都多挂两块盘，启动/调度时序整体偏移（shfeat 的后台作业提示符判定
    // 因此从稳定通过变成 200 秒超时）。
    const args = [
      '-machine', 'q35',
      // IOMMU：用户态 NIC 驱动的 DMA 域前置条件（N1a）。未启用翻译时
      // 设备保持直通，不影响现有启动；内核负责后续 DMAR/域初始化。
      // FORMA_QEMU_NO_IOMMU=1 可在不改源码的前提下 A/B 掉这项，专门用来
      // 判断"开机变慢/设备异常"是不是 VT-d 引起的。
      ...(process.env.FORMA_QEMU_NO_IOMMU === '1'
        ? []
        : ['-device', 'intel-iommu,intremap=off,eim=off',
           '-global', 'intel-iommu.caching-mode=on']),
      // 加速器:FORMA_QEMU_ACCEL=whpx 优先硬件虚拟化(需启用 Windows
      // 虚拟机监控程序平台特性并重启);未启用或未设置时回退 TCG。
      // 多个 -accel 按序尝试,前面失败自动落到下一个。
      // 记录/重放（rr）：把一次失败的开机冻成可反复重放的状态，后续调试
      // 不再受"25% 概率、30 秒一次"的限制。
      //
      // QEMU 的 rr 要求 icount + 单线程 TCG；因此 rr 模式下把 accel 换成
      // thread=single（vCPU 轮转），并加 -rtc clock=vm（否则重放时会等真实
      // 时间）。只在 FORMA_RR=record|replay 时生效，正常测试不受影响。
      ...(process.env.FORMA_RR
        ? ['-accel', `tcg,thread=single,tb-size=${process.env.FORMA_QEMU_TB || '1024'}`]
        // 默认走 WHPX（宿主已启用虚拟机监控程序平台）：实机实测 workbench 用例
        // 40s(TGC) → 11~13s(WHPX)，GUI 帧时也降一个量级。`FORMA_QEMU_ACCEL=tcg`
        // 可强制回到软件模拟（内核/AVX 类用例需要时用）。
        : process.env.FORMA_QEMU_ACCEL !== 'tcg'
          ? ['-accel', 'whpx']
          // 宿主侧稳定性：QEMU 11.0.x 的 MTTCG 偶发
          // `bql_lock_impl: assertion failed (!bql_locked())` 直接 abort
          // （表现：串口戛然而止、QEMU exit code=3、guest 毫无记录）。
          // 需要区分"guest 问题"与"QEMU 问题"时用单线程 TCG。
          // 注意：QEMU 11 在**单线程** TCG 下 vCPU 跑在主线程、已持 BQL，
          // 任何 vCPU 路径再取 BQL（中断注入/设备完成）都会命中
          // `bql_lock_impl: g_assert(!bql_locked())` 直接 abort。
          // 必须显式 thread=multi，不能只写 `tcg,tb-size=…`（默认值不可依赖）。
          : process.env.FORMA_QEMU_TCG_SINGLE === '1'
            ? ['-accel', `tcg,thread=single,tb-size=${process.env.FORMA_QEMU_TB || '1024'}`]
            : ['-accel', `tcg,thread=multi,tb-size=${process.env.FORMA_QEMU_TB || '1024'}`]),
      ...(process.env.FORMA_RR
        ? [
            '-icount',
            `shift=auto,rr=${process.env.FORMA_RR},rrfile=${
              process.env.FORMA_RR_FILE ||
              path.join(__dirname, 'rr.bin').replace(/\\/g, '/')
            }`,
            '-rtc',
            'clock=vm',
          ]
        : []),
      // fputest/XSAVE 验证需要 AVX(qemu64 默认模型没有);内核运行时
      // 探测,对不支持的特性自动回退,对其它回归无影响。
      // FORMA_QEMU_CPU 可覆盖：Windows TCG 上 -cpu max 的 AVX-512 实现
      // 偶发让 QEMU 自身 0xC0000005 崩溃；shell/tty 用例用 qemu64 即可。
      // WHPX 上 `-cpu max` / `-cpu host` 都会让 OVMF 在 PlatformPei 里异常
      // （"Find image based on IP ... PlatformPei.dll"），qemu64 正常。
      '-cpu', process.env.FORMA_QEMU_CPU || (process.env.FORMA_QEMU_ACCEL === 'tcg' ? 'max' : 'qemu64'),
      '-drive', `if=pflash,format=raw,readonly=on,file=${OVMF}`,
      '-device', 'ich9-ahci,id=ahci',
      // FORMA_QEMU_CACHE：块层缓存模式。QEMU 11.0.x 的 `bql_lock_impl` 断言
      // 与 I/O 完成路径相关，用 unsafe 可验证是否由 flush/writethrough 触发。
      // FORMA_QEMU_SNAPSHOT=1：把磁盘改成临时 overlay（不改 disk.img）。
      // 用于区分"宿主 abort 是否由镜像文件写回/flush 触发"。
      ...(process.env.FORMA_QEMU_SNAPSHOT === '1' ? ['-snapshot'] : []),
      '-drive', `id=root,file=${this.disk},format=raw,if=none` +
        (process.env.FORMA_QEMU_CACHE ? `,cache=${process.env.FORMA_QEMU_CACHE}` : ''),
      // FORMA_NVME=1：根盘挂 NVMe（复现 NVMe 启动路径的损坏）；默认仍 AHCI。
      ...(process.env.FORMA_NVME === '1'
        ? ['-device', 'nvme,id=nvme0,serial=formaroot', '-device', 'nvme-ns,drive=root,bus=nvme0']
        : ['-device', 'ide-hd,drive=root,bus=ahci.0']),
      // P1 数据盘:/Volumes 自动挂载验收用(仅 volumes 用例显式要求时挂)。
      ...(this.dataDisks && fs.existsSync(path.join(__dirname, 'fixtures', 'data.img'))
          ? ['-drive', `id=data,file=${path.join(__dirname, 'fixtures', 'data.img').replace(/\\/g, '/')},format=raw,if=none`,
             '-device', 'ide-hd,drive=data,bus=ahci.1']
          : []),
      // P2 FAT 测试盘:未格式化空盘(仅 volumes 用例显式要求时挂)。
      ...(this.dataDisks && fs.existsSync(path.join(__dirname, 'fixtures', 'data2.img'))
          ? ['-drive', `id=data2,file=${path.join(__dirname, 'fixtures', 'data2.img').replace(/\\/g, '/')},format=raw,if=none`,
             '-device', 'ide-hd,drive=data2,bus=ahci.2']
          : []),
      '-drive', `id=esp,file=fat:rw:${this.esp.replace(/\\/g, '/')},format=raw,if=none`,
      // FORMA_NO_XHCI=1：整块 xHCI 控制器都不挂（连 USB 存储一起），用于
      // 对照"故障是否来自 xHCI 这条链"。注意：测试镜像的 ESP 平时就挂在
      // usb-storage 上，直接拔控制器会连引导盘一起消失（固件阶段就找不到
      // BOOTX64.EFI，内核根本没启动，日志停在 PXE）。
      // 因此这一臂把 ESP 改挂到 AHCI 的最后一个端口（ahci.3）：固件仍能
      // 从 ESP 引导，而内核侧完全没有 xHCI。**不要用 virtio-blk 挂 ESP**
      // （实测会让根盘编号错位：RedoxFS 挂到了 ESP 上，init 找不到）。
      ...(process.env.FORMA_NO_XHCI === '1' ? [
        // AHCI 上的 ESP 是固定盘，OVMF 不会像 USB 那样自动加启动项；
        // 不给 bootindex 时 BDS 会掉进 "EFI Internal Shell"（实测：
        // 串口停在 Shell>，看起来像"没 abort"，其实根本没进内核）。
        '-device', 'ide-hd,drive=esp,bus=ahci.3,bootindex=1',
      ] : [
        '-device', 'qemu-xhci,id=xhci',
        '-device', 'usb-storage,drive=esp,bus=xhci.0,bootindex=1',
        // FORMA_NO_KBD=1：不挂键盘设备，用于 A/B 取证（崩溃是否依赖键盘 IRQ 路径）。
        // FORMA_NO_HID=1：不挂任何 HID 设备（键盘+数位板），但保留 xHCI 与 usb-storage。
        // 用来区分"键盘"与"xHCI/HID 轮询路径"——之前只拔键盘时数位板还在跑。
        ...(process.env.FORMA_NO_KBD === '1' || process.env.FORMA_NO_HID === '1' ? [] : ['-device', 'usb-kbd,bus=xhci.0']),
        ...(process.env.FORMA_NO_HID === '1'
          ? []
          : process.env.FORMA_REL_MOUSE === '1'
            ? ['-device', 'usb-mouse,bus=xhci.0'] // boot 鼠标：相对位移 + 滚轮
            : ['-device', 'usb-tablet,bus=xhci.0']),
      ]),
      // GPU 模式（gpu:'venus' / 'virgl'）只是**追加**一块 virtio-gpu-gl；启动显示仍用
      // 标准 VGA（bootloader/早期日志依赖它），否则 guest 在串口初始化前就卡住。
      // venus 额外要求宿主 virglrenderer 带 render server；virgl 只用到普通 virgl 通道。
      ...(this.gpu === 'venus'
        ? ['-device', 'virtio-gpu-gl-pci,venus=on,blob=on,hostmem=1G']
        : this.gpu === 'virgl'
          ? ['-device', 'virtio-gpu-gl-pci']
          : []),
      // 显示设备。GUI 默认就是 **纯 `virtio-gpu-pci`**（RAM 扫描资源，没有任何
      // VGA 兼容层）。`-vga std`（Bochs VBE，帧缓冲是一块 PCI BAR 的纯 MMIO，
      // WHPX 下每 64B 一次 VM exit：一帧 264KB → 4.4ms、整窗 → 40ms）只在
      // `FORMA_QEMU_VGA=std` 显式指定时才出现，属于已否掉的旧路径
      // （2026-12-09 实测对比见 docs 0011 第 10 节）。
      //
      //   * `xres/yres` 必须给：`-display none` 下 GET_DISPLAY_INFO 只报默认
      //     1280x800，驱动会照它建扫描资源，dock/窗口坐标就全歪了。
      //   * **必须 `-vga none`**：q35/pc 在没有 `-vga` 参数时会自动补一块默认
      //     std VGA。同时存在 VGA 时 OVMF 的 GOP 绑在 VGA 上，客机接管后把像素
      //     刷进 virtio 资源，屏上却显示那块再没人画的 VGA 控制台，画面冻在
      //     bootloader 那一帧。
      //   * 纯 virtio-gpu 下 OVMF 只给 BltOnly GOP（没有线性帧缓冲），bootloader
      //     因此**只往串口打日志**（`Display::headless`），不再付每字一次 Blt
      //     的开机成本；屏幕要等 virtio_gpu.kmod 接管 2D 扫描资源后才亮。
      //   * `FORMA_QEMU_VGA=virtio-vga` 是带 VGA 兼容层的同一块卡（OVMF 出线性
      //     GOP，开机有字），留作 A/B；`_MODE=append` 只用于取证。
      ...(process.env.FORMA_QEMU_VGA === 'virtio-vga'
        ? ['-device', 'virtio-vga,xres=1920,yres=1080']
        : process.env.FORMA_QEMU_VGA === 'virtio-gpu' ||
            (!process.env.FORMA_QEMU_VGA && !this.gpu)
          ? ['-device', 'virtio-gpu-pci,xres=1920,yres=1080']
          : []),
      ...((process.env.FORMA_QEMU_VGA === 'virtio-gpu' || process.env.FORMA_QEMU_VGA === 'virtio-vga' ||
          (!process.env.FORMA_QEMU_VGA && !this.gpu))
        ? (process.env.FORMA_QEMU_VGA_MODE === 'append' ? ['-vga', 'std'] : ['-vga', 'none'])
        : ['-vga', process.env.FORMA_QEMU_VGA || 'std']),
      '-m', this.mem,
      '-smp', String(this.smp),
      '-display', (this.gpu === 'venus' || this.gpu === 'virgl')
        ? (process.env.FORMA_QEMU_GL_DISPLAY || 'egl-headless,gl=on')
        : (process.env.FORMA_QEMU_DISPLAY || 'none'),
      // GDB 写断点取证：`FORMA_QEMU_GDB=1` 时开 gdbstub 并**暂停在复位**，
      // 由 boot/test/gdbwatch.js 设 TCG 写断点（Z2）后再放行。
      ...(process.env.FORMA_QEMU_GDB
        ? ['-S', '-gdb', 'tcp::' + (process.env.FORMA_QEMU_GDB_PORT || '1234')]
        : []),
      // xHCI 追踪：`FORMA_QEMU_TRACE=1` 时把 usb_xhci_* 事件写成文件，
      // 用于回答"问题在 guest 还是 QEMU 侧"：TRB 被抓取了吗、端点被 kick
      // 了吗、设备是 NAK 还是根本不投包。默认文件名带 run idx，避免
      // 多轮互相覆盖（否则只能拿到最后一轮的 trace）。
      ...(process.env.FORMA_QEMU_TRACE
        ? [
            // usb_kbd_* 用来回答"按键到底进没进 QEMU"：只有 xHCI 侧时
            // 无法区分"host 没收到键"与"guest 没武装端点"。
            '-trace', 'enable=usb_xhci_*',
            '-trace', 'enable=usb_kbd_*',
            // IOMMU：回答"设备 DMA 是否真的经过翻译 / 是否 fault"。
            // QEMU 的事件名是 vtd_* / x86_iommu_*（不是 intel_iommu_*）。
            '-trace', 'enable=vtd_*',
            '-trace', 'enable=x86_iommu_*',
            '-trace', 'file=' + (process.env.FORMA_QEMU_TRACE_FILE
              || `boot/test/_xhci_trace_${process.env.FORMA_RUN_IDX || '0'}.log`),
          ]
        : []),
      '-no-reboot', '-no-shutdown',
      // 串口走 TCP socket(不用 file):file 后端有 ~4KB 缓冲,日志量少时
      // 小写入(登录提示/命令提示符)会滞留几十秒,登录/提示符判定假超时。
      // rr 模式下用**文件**做串口：重放时 guest 全速跑完，socket 客户端
      // 还没连上输出就结束了（实测 len=0）。文件不受连接时序影响。
      // FORMA_QEMU_SERIAL_NULL=1：COM1 直接丢弃（-serial null），验证
      // "宿主 abort 是否由串口 chardev 写入阻塞触发"。此时 COM1 无日志，
      // 只看 QEMU 是否还 exit code=3。
      ...(process.env.FORMA_QEMU_SERIAL_NULL === '1' ? ['-serial', 'null'] : []),
      ...(process.env.FORMA_RR
        ? ['-serial', `file:${this.serialF}`]
        // FORMA_SERIAL_FILE=1：改用文件串口。用于区分"QEMU 宿主 abort 是否
        // 由 socket chardev 触发"（socket 后端从 vCPU 线程写，QEMU 11.0.x
        // 有 bql 断言风险）。注意文件后端有小写入缓冲，提示符判定可能变慢。
        : process.env.FORMA_SERIAL_FILE === '1'
          ? ['-serial', `file:${this.serialF}`]
          : [
            '-chardev',
            `socket,id=forma_ser,host=127.0.0.1,port=${this.serialPort},server=on,wait=off`,
            '-serial',
            'chardev:forma_ser',
          ]),
      '-qmp', `tcp:127.0.0.1:${this.port},server,nowait`,
      ...this.extra,
    ];
    this.args = args;
    this.proc = spawn(QEMU, args, { stdio: ['ignore', 'ignore', 'pipe'] });
    // 从 spawn 起算静默：如果 QEMU 根本没起来/一个串口字节都没有，
    // 30s 看门狗也必须能触发（否则会等用例自己的 150s×5 登录超时）。
    this.lastSerial = Date.now();
    this.stderr = '';
    // rr 模式读文件（见 -serial 参数），不用 socket 缓冲。
    this.serialBuf = (process.env.FORMA_RR || process.env.FORMA_SERIAL_FILE === '1') ? undefined : '';
    this.serialSock = null;
    this.proc.stderr.on('data', d => { this.stderr += d.toString(); });
    this.proc.on('error', e => { this.spawnErr = e; });
    // 串口 socket:立即连接并持续累积(实测 file: 后端会缓冲小写入)。
    for (let i = 0; i < 100 && !this.serialSock && !process.env.FORMA_RR && process.env.FORMA_SERIAL_FILE !== '1'; i++) {
      await new Promise(resolve => {
        const s = net.connect(this.serialPort, '127.0.0.1', () => {
          this.serialSock = s;
          s.on('data', d => {
            this.serialBuf += d.toString('utf8');
            this.lastSerial = Date.now();
            // FORMA_FAST_FAIL=1：一旦出现崩溃签名立刻杀 QEMU，把单次采样从
            // 91–222 s 压到 ~40 s，这样"每臂 ≥10 次"的 A/B 才跑得动（§12.23.3）。
            if (process.env.FORMA_FAST_FAIL === '1' && !this.fastFailed &&
                /\[FAULT\] (pf|ud) rip outside code=|KERNEL EXCEPTION|KERNEL PANIC/.test(this.serialBuf)) {
              this.fastFailed = true;
              try { this.proc.kill('SIGKILL'); } catch {}
            }
          });
          s.on('error', () => {});
          resolve();
        });
        s.once('error', () => { try { s.destroy(); } catch {} resolve(); });
      });
      if (!this.serialSock) await sleep(100);
    }
    // 默认 30s 串口静默看门狗：一旦停摆就杀 QEMU，并让正在等待的
    // waitScreen/waitPrompt/echoSeen 在下一次轮询（≤100ms）抛出
    // stallError（带最后 VGA + 串口尾部）。
    this.stalled = false;
    if (STALL_SECONDS > 0) {
      const stallMs = STALL_SECONDS * 1000;
      this._stallWatch = setInterval(() => {
        if (this.stalled || this.stallCapturing || !this.proc) return;
        if (this.lastSerial && Date.now() - this.lastSerial > stallMs) {
          // 先抓各核寄存器（诊断死锁在哪把锁上），再杀 QEMU。
          // 不能直接 kill：stallError 里只有寄存器现场才能定位 SMP 死锁。
          this.stallCapturing = true;
          clearInterval(this._stallWatch);
          this._stallWatch = null;
          (async () => {
            try {
              this.stallRegs = await this.registers();
              // 定时器"停摆"的判据在 LAPIC 里：LVT TIMER 的 mask/mode、
              // TMICT/TSCDEADLINE、ISR/IRR。四核 idle 且串口静默时，这几项
              // 能直接区分"one-shot 没装" / "被 mask" / "ISR 没 EOI"。
              // 每个核都要抓：BSP 停摆、AP 还在跑是很常见的形态。
              for (let i = 0; i < this.smp; i++) {
                try {
                  const lp = await this.qmp('human-monitor-command', {
                    'command-line': 'info lapic', 'cpu-index': i,
                  });
                  if (lp && lp.return) this.stallRegs.push(`--- lapic cpu${i} ---\n` + lp.return);
                } catch {}
              }
            } catch (e) {
              this.stallRegs = ['(register capture failed: ' + e.message + ')'];
            }
            this.stalled = true;
            try { this.proc.kill('SIGKILL'); } catch {}
          })();
        }
      }, 500);
    }
    // FORMA_FAST_STALL=<秒>：串口静默超过该秒数即判"停摆"并杀 QEMU。
    // 停摆是当前最常见的失败形态（91/222 s 空等），压到 25 s 才能做大样本 A/B。
    if (process.env.FORMA_FAST_STALL) {
      const ms = parseInt(process.env.FORMA_FAST_STALL, 10) * 1000;
      this._stall = setInterval(() => {
        if (this.fastFailed) return;
        if (this.lastSerial && Date.now() - this.lastSerial > ms) {
          this.fastFailed = true;
          this.stalled = true;
          try { this.proc.kill('SIGKILL'); } catch {}
          clearInterval(this._stall);
        }
      }, 500);
    }
    await this.waitForQmp(15000);
    if (this.spawnErr) throw new Error(`QEMU failed to start: ${this.spawnErr.message}`);
    if (this.exited()) throw new Error(`QEMU exited before QMP connection (code ${this.proc.exitCode})${this.stderr ? `\n${this.stderr}` : ''}`);
    await sleep(200);
    send(this.sock, { execute: 'qmp_capabilities' });
    await sleep(200);
    // 重放模式启动后是暂停状态，必须显式 cont 才开始跑。
    if (process.env.FORMA_RR === 'replay') {
      send(this.sock, { execute: 'cont' });
      await sleep(50);
    }
    // The interactive system now starts at login. Keep existing headless
    // regression cases focused on their command under test by authenticating
    // the built-in root account. Boot diagnostics can opt out to inspect the
    // pre-authentication screen.
    // GUI 目标（M4 起）没有 tty/login：等桌面宿主的就绪标记，而不是登录提示。
    if (this.authenticate && this.target === 'gui') {
      const end = Date.now() + testTimeout(150000);
      while (Date.now() < end) {
        checkVm(this);
        const s = this.serial();
        if (s.includes('WORKBENCH READY')) return;
        await sleep(150);
      }
      throw new Error(`GUI 目标启动超时（没有 WORKBENCH READY / compd ready）\n${this.serial().slice(-800)}`);
    }
    if (this.authenticate) {
      await waitScreenOrSerial(this, 'FormaOS login:', 150000);
      // 登录判定用串口增量(本次尝试之后的新输出):TTF 接管后控制台只写
      // framebuffer,B8000 文本面没有登录行。串口行是唯一文本来源。
      const waitTail = async (from, needle, ms) => {
        const end = Date.now() + ms;
        while (Date.now() < end) {
          checkVm(this);
          if (this.serial().slice(from).includes(needle)) return true;
          // TTF/CJK 渲染器接管控制台后,shell 的行可能只落到 framebuffer
          // (B8000 文本面没有),串口也可能滞后 —— VGA 同样是权威来源。
          try {
            const screen = await this.vga();
            if (screen.text.includes(needle)) return true;
          } catch {}
          await sleep(100);
        }
        return false;
      };
      // 串口登录优先（除非用例显式要求 HID 登录）：tty 的 stdin 是内核
      // **一等输入源**，登录不依赖 QEMU send-key→xHCI→usbdrv 这条有已知
      // 枚举抖动的链路（0005 §12.30/§12.35：偶发 cc=6/stall + EP0 超时后
      // usb-kbd 根本没注册，send-key 永远进不了内核）。这里只读串口增量，
      // 不做昂贵的 VGA pmemsave，登录通常 1–2s 完成。
      // 专门测 HID 的用例仍用 vm.type/vm.key 注入，不受登录方式影响。
      const waitSerialTail = async (from, needle, ms) => {
        const end = Date.now() + ms;
        while (Date.now() < end) {
          checkVm(this);
          if (this.serial().slice(from).includes(needle)) return true;
          await sleep(50);
        }
        return false;
      };
      let logged_in = false;
      if (this.serialSock) {
        for (let attempt = 0; attempt < 3 && !logged_in; attempt++) {
          const mark = this.serial().length;
          this.serialSock.write('\x15root\n');
          if (await waitSerialTail(mark, 'Password:', testTimeout(15000))) {
            const m2 = this.serial().length;
            this.serialSock.write('root\n');
            logged_in = await waitSerialTail(m2, 'root@formaos', testTimeout(20000));
          }
          if (!logged_in) await sleep(300);
        }
      }
      // HID 登录兜底：串口输入不可用（或用例禁用）时，等 usbdrv 注册后
      // 用 send-key 登录。4 vCPU 启动更快，login 提示可能早于 usbdrv 注册。
      if (!logged_in) {
        for (let i = 0; i < 40 && !this.serial().includes('device registered'); i++) {
          await sleep(500);
        }
        // HID 泵/PS2 注入在 "device registered" 之后还有一段启动窗口，立刻
        // 注入会丢首批按键；留 3s 稳定期。
        await sleep(3000);
      }
      for (let attempt = 0; attempt < (logged_in ? 0 : 4); attempt++) {
        const mark = this.serial().length;
        const in0 = this.inputScancodes();
        await this.type('root');
        await this.key('ret');
        if (!(await waitTail(mark, 'Password:', testTimeout(40000)))) {
          // 内核侧计数（[IN] scan|byte=）没动 → 按键根本没到内核（输入设备
          // 还没就绪 / 首批注入被丢）。这时多等一会儿再重发，别当成密码错。
          if (this.inputScancodes() === in0) await sleep(2000);
          await sleep(500);
          continue;
        }
        await this.type('root');
        await this.key('ret');
        logged_in = await waitTail(mark, 'root@formaos', testTimeout(25000));
        if (!logged_in) await sleep(500);
      }
      // 最后再用串口试一轮（HID 路径耗尽后）：tty 的串口 stdin 是内核
      // **一等输入源**，不依赖 usb-kbd 是否枚举成功。不修改 inputMode ——
      // 专门测 HID 的用例仍按原通路注入按键，若 HID 真坏会在自己的断言处
      // 失败，不会被登录方式掩盖。
      if (!logged_in && this.serialSock) {
        for (let attempt = 0; attempt < 3 && !logged_in; attempt++) {
          const mark = this.serial().length;
          this.serialSock.write('\x15root\n');
          if (await waitSerialTail(mark, 'Password:', testTimeout(15000))) {
            const m2 = this.serial().length;
            this.serialSock.write('root\n');
            logged_in = await waitSerialTail(m2, 'root@formaos', testTimeout(20000));
          }
          if (!logged_in) await sleep(300);
        }
      }
      if (!logged_in) {
        // 带串口尾部：区分"没等到登录/密码提示符"与"认证过了但 shell 提示符
        // 没出现"——这两类失败在串口上的最后一行完全不同。
        const tail = this.serial().split('\n').slice(-25).join('\n');
        throw new Error(
          'login failed: 3 次尝试未获得 root shell 提示符\n--- serial tail ---\n' + tail,
        );
      }
      this.authenticated = true;
    }
    this.started = true;
  }

  async waitForQmp(timeout) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
      checkVm(this);
      if (this.spawnErr) throw new Error(`QEMU failed to start: ${this.spawnErr.message}`);
      if (this.exited()) throw new Error(`QEMU exited before QMP connection (code ${this.proc.exitCode})${this.stderr ? `\n${this.stderr}` : ''}`);
      try {
        this.sock = await connectRetry(this.port, 1);
        return;
      } catch {}
      await sleep(100);
    }
    throw new Error(`QEMU QMP did not become ready within ${timeout}ms${this.stderr ? `\n${this.stderr}` : ''}`);
  }

  // QMP 请求/响应（`send` 是单向的；这里需要读回 HMP 的文本输出）。
  qmp(cmd, args) {
    return new Promise((resolve) => {
      const id = `q${this._qmpSeq = (this._qmpSeq || 0) + 1}`;
      const sock = this.sock;
      const onData = (buf) => {
        for (const line of buf.toString('utf8').split('\n')) {
          if (!line.trim()) continue;
          let msg;
          try { msg = JSON.parse(line); } catch { continue; }
          if (msg.id === id) {
            sock.off('data', onData);
            resolve(msg);
          }
        }
      };
      sock.on('data', onData);
      const req = { execute: cmd, id };
      // 无参数命令（stop/cont）不要带 `arguments: {}`：部分 QMP 版本按
      // schema 拒绝多余参数。
      if (args !== undefined && args !== null && !(typeof args === 'object' && Object.keys(args).length === 0)) {
        req.arguments = args;
      }
      send(sock, req);
      setTimeout(() => { try { sock.off('data', onData); } catch {} resolve(null); }, 8000);
    });
  }

  /// 抓所有 vCPU 的寄存器现场。
  ///
  /// 必须用 QMP `human-monitor-command` 的 `cpu-index` 参数选核：旧实现先
  /// 发一条 `cpu N` 再发 `info registers`，每次都是独立的 HMP 调用，
  /// 选择不保证保留——实测四个核返回**完全相同**的 RIP/RSP/CR3（不可能），
  /// 会把"各核停在不同锁上"误判成"全停一处"。`info registers -a` 在本机
  /// QEMU 上也不可用（返回空），所以走 cpu-index。
  async registers() {
    const out = [];
    for (let i = 0; i < this.smp; i++) {
      const r = await this.qmp('human-monitor-command', {
        'command-line': 'info registers', 'cpu-index': i,
      });
      out.push((r && r.return) || '');
    }
    return out;
  }

  /// USB tablet 绝对坐标(0..32767)。用于鼠标/选区测试。
  async mouseMove(x, y) {
    const ax = Math.max(0, Math.min(32767, Math.round(x)));
    const ay = Math.max(0, Math.min(32767, Math.round(y)));
    await this.qmp('input-send-event', {
      events: [
        { type: 'abs', data: { axis: 'x', value: ax } },
        { type: 'abs', data: { axis: 'y', value: ay } },
      ],
    });
  }

  async mouseButton(down, button = 'left') {
    await this.qmp('input-send-event', {
      events: [{ type: 'btn', data: { down, button } }],
    });
  }

  /// 滚轮。QMP 的 button 取 'wheel-up' / 'wheel-down'，每次一个"格"。
  /// 指针位置由先把 mouseMove 到目标再调用本函数决定（滚轮事件送给指针下的控件）。
  async mouseWheel(dir = 'down', times = 1) {
    const button = dir === 'down' ? 'wheel-down' : 'wheel-up';
    for (let i = 0; i < times; i++) {
      await this.qmp('input-send-event', { events: [{ type: 'btn', data: { down: true, button } }] });
      await this.qmp('input-send-event', { events: [{ type: 'btn', data: { down: false, button } }] });
      await sleep(60);
    }
  }

  async key(combo) {    // 串口是一等输入源（tty 从 stdin 读串口字节，走同一条行规程）。
    // 默认 inputMode='serial' 时优先走它：HID send-key 有已知的丢键/枚举
    // 抖动（§12.30/§12.35），交互类用例（editor/termfeat）会因此假失败。
    // 只有显式 FORMA_TEST_INPUT=hid 的 HID 专项用例仍用 QMP send-key。
    if (this.inputMode !== 'hid' && this.serialSock) {
      const bytes = comboToBytes(combo);
      if (bytes !== null) {
        this.serialSock.write(bytes);
        await sleep(30);
        return;
      }
    }
    const keys = combo.split('+').map(k => ({ type: 'qcode', data: k }));
    // 必须读回 QMP 回执：单向 write 失败/被拒时 harness 会以为"键已发"，
    // 实际 QEMU 一份报表都没收到（现场：同一 guest 镜像，有的 boot 里
    // usb_xhci_xfer_start 只有 2 次、没有一次按键完成事件）。
    const r = await this.qmp('send-key', { keys });
    if (!r || (r.error && r.error.class)) {
      this.keyErrors = (this.keyErrors || 0) + 1;
      if (this.keyErrors <= 3) {
        process.stderr.write(`[harness] send-key failed: ${JSON.stringify(r)}\n`);
      }
    }
    await sleep(55);
  }
  async type(str) {
    for (const ch of str) { const c = keysFor(ch); if (c) await this.key(c[0]); }
  }

  /// 按住一个键 `holdMs` 毫秒再松开（QMP `send-key` 的 hold-time）。
  /// `key()` 是按下即抬起，无法触发内核 autorepeat；需要"长按"语义的
  /// 用例（winshell 的键盘重复断言）走这里。始终走 HID/QMP，不走串口：
  /// 串口不是按键流，没有按住概念。
  async keyHold(combo, holdMs) {
    const keys = combo.split('+').map(k => ({ type: 'qcode', data: k }));
    const r = await this.qmp('send-key', { keys, 'hold-time': holdMs });
    if (!r || (r.error && r.error.class)) {
      throw new Error(`send-key(hold ${holdMs}ms) failed: ${JSON.stringify(r)}`);
    }
    await sleep(holdMs + 100);
  }

  /// M4：GUI 目标没有 tty/login，命令必须走 HID 打进 Workbench 桌面。
  /// 临时切到 hid 发一行（force 保证不走串口），再恢复原输入方式。
  async runInDesktop(cmd) {
    // GUI 目标里命令没有 shell 可打，先确认 desktop 已经上屏就绪。
    if (!this.serial().includes('WORKBENCH READY')) {
      const end = Date.now() + 120000;
      while (Date.now() < end && !this.serial().includes('WORKBENCH READY')) await sleep(200);
      if (!this.serial().includes('WORKBENCH READY')) {
        throw new Error('Workbench 未就绪（串口没有 WORKBENCH READY）');
      }
    }
    const prev = this.inputMode;
    // 首报丢失会让整条命令石沉大海（桌面不会收到任何字符）。判据是桌面把
    // 命令执行出去（串口出现命令行回执），没出现就 Ctrl-U 清行重打。
    const base = this.serial().length;
    // 桌面执行命令时的回执行形如 `[run] winhold -> /Apps/...`，不含空格原文。
    const want = cmd.startsWith('run ') ? ('[run] ' + cmd.slice(4)) : cmd;
    for (let attempt = 0; attempt < 3; attempt++) {
      if (attempt > 0) {
        await this.key('ctrl+u');
        await sleep(200);
      }
      // 前两次走 HID（Workbench 只认 seat 按键流）；最后一次退回串口，
      // 覆盖"这次 boot 的 USB 键盘根本没枚举上"（usbdrv beat 里 kbd 计数
      // 冻住）——这种 boot 里 HID send-key 一个字节都到不了内核。
      this.inputMode = attempt < 2 ? 'hid' : 'serial';
      await this.type(cmd);
      await this.key('ret');
      this.inputMode = prev;
      const end = Date.now() + 9000;
      while (Date.now() < end) {
        if (this.serial().slice(base).includes(want)) return;
        await sleep(300);
      }
    }
    // 三次都没回执：交给调用方的 waitSerial 报错，避免这里吞掉上下文。
  }

  /// 内核侧输入计数（`[IN] scan|byte=0x<scan><byte>` 的扫描码部分）。
  /// 用于验证注入的按键是否真的到达内核；拿不到就返回 0。
  inputScancodes() {
    const m = [...this.serial().matchAll(/\[IN\] scan\|byte=0x([0-9a-f]+)/g)];
    if (m.length === 0) return 0;
    const v = BigInt('0x' + m[m.length - 1][1]);
    return Number(v >> 32n);
  }
  // 输入一行并回车
  async line(str, { wait = true } = {}) {
    // 命令间留一点间隔：连发时 tty 的 pty 交付环可能被灌满，短写丢弃
    // 整行（tty 侧已改成写满重试，这里再降低触发概率）。
    if (this._lastLineAt && Date.now() - this._lastLineAt < 120) {
      await sleep(120 - (Date.now() - this._lastLineAt));
    }
    this._lastLineAt = Date.now();
    // **不要**在这里无条件抓 `vm.vga()`：它是 QMP pmemsave(8MB)，会暂停
    // vCPU。bootprobe 23 条命令 = 23 次暂停，足以把后台作业(fork/exec)的
    // 时序搅乱 —— 实测每条都抓时 bootprobe 4/4 卡死在 `sleep 1 > file &`。
    // 只有 `wait:false`（调用方要"屏幕变化"）才需要预先拍快照。
    const before = wait ? null : await this.vga();
    // TTF/框架缓冲控制台接管后 B8000 文本面可能为空，waitVgaChange 永远
    // 等不到变化。此时 `wait:false` 只需把命令发出去，调用方会看串口。
    const waitScreenChange = () =>
      before && before.text.trim() ? waitVgaChange(this, before.text) : Promise.resolve(null);
    const beforeSerial = this.serial();
    const prev = {
      text: before ? before.text : undefined,
      rows: before ? before.rows : undefined,
      serial: beforeSerial,
    };
    // HID 通路（QEMU send-key → xHCI → usbdrv → kbdout）偶发**整体停摆**：
    // 已确认 12 轮同序列走串口输入 100% 正常，走 HID 会卡在"不再回显"。
    // 内核侧根因是 xHCI HID 中断端点超时后不再补投（boot 日志那条
    // [XHCI] xfer timeout）。tty 本来就有两条一等输入源（kbdout / stdin），
    // 所以这里做会话级降级：HID 两次都等不到提示符就切串口输入继续。
    // 专门测键盘通路的用例（kbd2/cjk）用 vm.type/vm.key，不受影响。
    if (this.inputMode !== 'serial') {
      // HID 通路（QEMU send-key → xHCI → usbdrv → kbdout）在高频连打时会
      // **中途丢字符**（实测命令行停在 `... wc -l < /`）。旧逻辑只比回显
      // 前 10 个字符 + 重发整行，会把新行追加到残行后面变成垃圾行，然后
      // 300s 假超时。
      //
      // 这里的处理：整行回显必须**完整**才算送达；不完整就先发 Ctrl-U
      // 清掉残行再重发（最多 3 次），仍不完整才切串口。
      // 注意：只有"回显不完整"才重发——那种情况下 shell 根本没收到完整
      // 行，重发不可能造成命令被执行两次。
      for (let attempt = 0; attempt < 3; attempt++) {
        if (attempt > 0) {
          process.stderr.write(`[harness] line retry #${attempt}: ${JSON.stringify(str.slice(0, 30))}\n`);
          await this.key('ctrl+u'); // 清行（tty VKILL=0x15 / sh 内置编辑器都支持）
          await sleep(150);
        }
        const mark = this.serial().length;
        await this.type(str);
        await this.key('ret');
        // 给命令一个启动窗口:回显本身会让屏幕"变化",若立刻判最后一行是不是
        // 提示符,可能在命令真正开始前就误判完成。
        await sleep(400);
        if (!wait) return waitScreenChange();
        if (await echoSeen(this, mark, str, 2000)) {
          // 整行完整回显 = 命令已完整交给 shell：正常等提示符（慢命令允许长等）。
          try {
            return await waitPrompt(this, 60000, prev);
          } catch (e) {
            return await waitPrompt(this, 60000, prev);
          }
        }
      }
      // HID 连续 3 次都没把整行送进去 → 会话级降级到串口（tty 的第二条
      // 一等输入源）。先 Ctrl-U 清掉可能的残行。
      this.inputMode = 'serial';
      this.serialSock.write('\x15' + str + '\n');
      if (!wait) return waitScreenChange();
      return waitPrompt(this, 60000, prev);
    }
    if (!wait) {
      this.serialSock.write(str + '\n');
      return waitScreenChange();
    }
    this.serialSock.write(str + '\n');
    return waitPrompt(this, 60000, prev);
  }

  /// 等到串口连续 `ms` 没有新字节：给 shell 输出留出排空时间。
  /// 只用于测试节奏（shfeat 这类连续命令），不参与产品逻辑。
  /// 必须有上限：任何周期性日志（曾有过 250 ms 一条的 tty 诊断）都会让
  /// "安静"永远不成立，旧实现因此把 shfeat 卡了 78 分钟。
  async waitSerialQuiet(ms = 250) {
    let last = -1;
    let quiet = 0;
    const deadline = Date.now() + testTimeout(20000);
    while (quiet < ms) {
      checkVm(this);
      if (Date.now() >= deadline) return;
      const n = this.serial().length;
      if (n !== last) {
        last = n;
        quiet = 0;
      } else {
        quiet += 50;
      }
      await sleep(50);
    }
  }

  // 抓一块物理内存
  async pmem(addr, size) {
    const tmp = path.join(__dirname, `_pm_${this.port}_${this.pmemN++}.bin`).replace(/\\/g, '/');
    try { fs.unlinkSync(tmp); } catch {}
    // QEMU 11.x 的 TCG 下，运行态 QMP pmemsave 偶发触发
    // `bql_lock_impl: assertion failed (!bql_locked())`（host 直接 abort）。
    // 先 stop，dump 完再 cont，让 pmemsave 在暂停态执行。
    // **必须等 QMP 的 stop 响应**：只 sleep 50ms 不保证 QEMU 已处理完
    // stop，pmemsave 可能仍在运行态执行（实测仍会 abort）。
    await this.qmp('stop', {});
    try {
      await this.qmp('pmemsave', { val: addr, size, filename: tmp });
      // 大块 dump(8MB 级)在 TCG 下写入需要数秒,3.2s 固定等待会读到
      // 半截文件——按 size 比例放宽(≥1MB 给到 ~24s)。
      const maxWait = size > (1 << 20) ? 300 : 40;
      for (let i = 0; i < maxWait; i++) {
        if (fs.existsSync(tmp) && fs.statSync(tmp).size >= size) break;
        await sleep(80);
      }
      return fs.existsSync(tmp) ? fs.readFileSync(tmp) : Buffer.alloc(size);
    } finally {
      try { fs.unlinkSync(tmp); } catch {}
      await this.qmp('cont', {});
    }
  }

  // QMP screendump:抓当前屏幕成 PPM(含 framebuffer 渲染的像素字形成像)。
  // 用于 display-less(-display none)自动化的视觉取证:字形命中与否
  // (TTF 字形 vs 占位框)在 PPM 里可由后续脚本对比像素色块判断。
  async screendump(name) {
    const file = path.join(__dirname, name).replace(/\\/g, '/');
    send(this.sock, { execute: 'human-monitor-command',
                      arguments: { 'command-line': `screendump "${file}"` } });
    const deadline = Date.now() + 8000;
    while (Date.now() < deadline && !fs.existsSync(file)) await sleep(100);
    return fs.existsSync(file) ? file : null;
  }

  /// 仅用串口缓冲构造"屏幕"视图（不碰 QEMU pmemsave）。
  /// 串口是权威文本源；提示符等待/普通断言用它即可，避免 pmemsave 的
  /// `bql_lock_impl` host abort。需要真实 B8000 文本的用例仍显式调 vgaRaw()。
  ///
  /// 窗口取**最近 2000 行**（旧值 200）。200 行在 `forktest`/`smp` 这类
  /// "先打 A PASS/B PASS、再做几十次 fork 刷屏"的用例里会把**断言要的早期
  /// 输出挤出窗口**，表现成 `VGA missing "A PASS"`（实际串口里有）。串口是
  /// 线性缓冲，取 2000 行的成本可以接受（每次 ~100–200 KiB 拼接）。
  serialScreen() {
    const serial = this.serial().replace(/\r/g, '');
    const lines = serial.split('\n');
    const strip = (line) => line.replace(/\x1b\[[0-?]*[ -\/]*[@-~]/g, '');
    const rows = lines.map(strip).slice(-2000);
    // `rawRows` 保留 ANSI：Powerline 提示符的判据（结尾 `\x1b[0m`）只能看原文，
    // 剥掉转义后就认不出来了（§12.69 的第一版 promptOk 就踩了这个）。
    const rawRows = lines.slice(-2000);
    // `text` 用**全量**串口（剥 ANSI），不做 2000 行窗口：窗口曾把
    // `forktest`/`smp` 早期输出挤出去，表现成 `VGA missing "A PASS"`（串口里
    // 明明有）。用例里的 `vgaHas(g, ...)` / `screen.text.includes(...)` 因此
    // 等价于"全文串口断言"；`rows`/`rawRows` 仍是窗口视图（屏幕类判断用）。
    const text = lines.length ? lines.map(strip).join('\n') : '';
    const windowText = rows.join('\n');
    return { rows, rawRows, text, allText: text, windowText, vgaText: '' };
  }

  // 抓"屏幕"文本。**默认不碰 pmemsave**：串口是权威文本源，而 QEMU
  // 11.0.3 的 TCG 下 pmemsave 会偶发触发 host `bql_lock_impl` abort
  // （整台 VM 被 host 杀死，测试表现为 QEMU code=3）。当前用例没有任何
  // 一个依赖 B8000 原文（`vgaText` 无消费者），所以直接返回串口视图。
  async vga() {
    return this.serialScreen();
  }

  /// 真实 B8000 文本面（80x25，pmemsave）。仅供需要 legacy 文本的调试
  /// 脚本使用；普通用例请用 `vga()`。
  async vgaRaw() {
    const v = await this.pmem(0xB8000, 4000);
    const vgaRows = [];
    for (let r = 0; r < 25; r++) {
      let s = '';
      for (let c = 0; c < 80; c++) {
        const ch = v[(r * 80 + c) * 2];
        s += (ch >= 32 && ch < 127) ? String.fromCharCode(ch) : ' ';
      }
      vgaRows.push(s.replace(/\s+$/, ''));
    }
    const serialRows = this.serial()
      .replace(/\x1b\[[0-?]*[ -\/]*[@-~]/g, '')
      .replace(/\r/g, '')
      .split('\n')
      .slice(-200);
    const rows = [...vgaRows, ...serialRows];
    return { rows, text: rows.join('\n'), vgaText: vgaRows.join('\n') };
  }

  // 读当前串口日志
  serial() { if (this.serialBuf !== undefined) return this.serialBuf; try { return fs.readFileSync(this.serialF, 'utf8'); } catch { return ''; } }

  /// 串口当前位置（给 `noCrash(vm, vm.mark())` 用：只看这一点之后的内容）。
  mark() { return this.serial().length; }

  // QEMU 是否已复位/退出（三重错误在 -no-reboot 下会让进程退出）
  exited() { return this.proc && this.proc.exitCode !== null; }

  async stop() {
    if (this.reuse) return;
    await this.forceStop();
  }

  async forceStop() {
    // FORMA_KEEP_SERIAL=1：把本台 VM 的完整串口留到 boot/test/_serial_keep_<port>.log。
    // 失败现场默认只带 30 行，排"某条命令后不再出提示符"时不够用。
    if (process.env.FORMA_KEEP_SERIAL === '1' || process.env.FORMA_SERIAL_TRACE === '1') {
      try {
        fs.writeFileSync(path.join(__dirname, `_serial_keep_${this.port}.log`), this.serial());
      } catch {}
    }
    if (this._stallWatch) {
      clearInterval(this._stallWatch);
      this._stallWatch = null;
    }
    this.stalled = false;
    try { send(this.sock, { execute: 'quit' }); } catch {}
    // 优雅等待 QEMU 退出(清刷写缓存、落盘元数据):强杀会丢 guest 写,
    // redoxfs 无日志 → 元数据损坏 → 下一台 VM 的 FS 缺文件(电池内
    // 第二台起全部启动失败的根因)。
    // rr 记录模式下 QEMU 退出前要把重放日志的头写回文件（几十 MB 的 flush），
    // 10s 不够会把 rrfile 留成坏头（重放时报 invalid input log file version）。
    const deadline = Date.now() + (process.env.FORMA_RR ? 60000 : 10000);
    while (Date.now() < deadline && this.proc.exitCode === null && !this.proc.signalCode) {
      await sleep(100);
    }
    try { this.proc.kill(); } catch {}
    try { this.sock.destroy(); } catch {}
    try { if (this.serialSock) this.serialSock.destroy(); } catch {}
    this.serialSock = null;
    await sleep(100);
    try { fs.unlinkSync(this.serialF); } catch {}
    ACTIVE_VMS.delete(this);
    if (this.sessionKey && SESSION_VMS.get(this.sessionKey) === this) SESSION_VMS.delete(this.sessionKey);
    this.started = false;
  }
}

async function stopAllVms() {
  await Promise.all(Array.from(ACTIVE_VMS, vm => vm.forceStop()));
}

async function resetAllVms() {
  await stopAllVms();
}

// ---- 断言辅助 ----------------------------------------------------------
class AssertionError extends Error {}
function assert(cond, msg) { if (!cond) throw new AssertionError(msg); }
function vgaHas(vm_vga, needle, msg) {
  assert(
    containsScreenText(vm_vga, needle),
    msg || `串口/屏幕未包含 "${needle}"\n--- TEXT ---\n${(vm_vga.text || '').slice(-4000)}`,
  );
}
/// "当前窗口里不应出现"（`rows` 窗口，不是全量串口）：`stress` 这类
/// "每轮不得出现 FAIL" 的判据必须只看本轮可见范围，全量历史里上一轮的
/// FAIL 会让它永远失败。
function vgaNotHas(vm_vga, needle, msg) {
  const view = vm_vga.windowText !== undefined ? vm_vga.windowText : vm_vga.text;
  assert(!view.includes(needle), msg || `当前窗口不应包含 "${needle}"`);
}
function vgaHasNormalized(vm_vga, needle, msg) {
  assert(containsScreenText(vm_vga, needle), msg || `VGA missing ${JSON.stringify(needle)}\n--- VGA ---\n${vm_vga.text}`);
}
function vgaNotHasNormalized(vm_vga, needle, msg) {
  const view = vm_vga.windowText !== undefined ? vm_vga.windowText : vm_vga.text;
  const compact = (t) => t.replace(/\s+/g, ' ').trim();
  assert(!compact(view).includes(compact(needle)), msg || `当前窗口不应包含 ${JSON.stringify(needle)}`);
}
function serialHas(txt, needle, msg) {
  assert(txt.includes(needle), msg || `串口未包含 "${needle}"\n--- SERIAL ---\n${txt}`);
}

/// 断言"最后出现了提示符"。同时认 plain（`$`/`#`）与 Powerline
/// （`user@host … \x1b[0m`）两种形态——`sh` 默认是 Powerline，直接断言
/// 字面量 `#` 会假失败（0005 §12.69）。
function promptOk(screen, msg) {
  const rows = Array.isArray(screen.rawRows) ? screen.rawRows : screen.rows || [];
  const ok = rows.some(row => isPromptLine(row));
  assert(
    ok,
    msg ||
      `未出现提示符（Powerline 或 plain）\n--- 尾部 ---\n${rows
        .slice(-8)
        .join('\n')}`,
  );
}
/// 只检查 `from` 之后的串口内容（默认从头）。
///
/// 为什么需要：一个用例经常在同一个 VM 里连续跑多条命令，其中某条可能来自
/// 已知有问题的探针（例如 asynctest）。从头扫描会把**更早**的 panic 文本算到
/// 当前用例头上，产生假阳性（实测把 aslr 误报成"内核异常"）。
function noCrash(vm, from = 0) {
  const s = vm.serial().slice(from);
  assert(!/KERNEL EXCEPTION|KERNEL PANIC|check_exception/.test(s),
    `检测到内核异常/panic:\n${s}`);
  assert(!vm.exited(), 'QEMU 已复位/退出（疑似三重错误）');
}

/// 等串口里出现某段文本（从 `from` 之后算）。GUI 目标没有 shell 提示符，
/// 命令输出只能靠 desktop 镜像到内核 console，所以用文本标记而不是 waitPrompt。
async function waitText(vm, needle, { timeout = 120000, from = 0, label = '' } = {}) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    if (vm.serial().slice(from).includes(needle)) return;
    if (vm.exited && vm.exited()) throw new Error(`QEMU 已退出，等 "${needle}" 失败`);
    await sleep(200);
  }
  const tail = vm.serial().slice(-800);
  throw new Error(`${label || '串口'}超时未出现 "${needle}"\n--- 尾部 ---\n${tail}`);
}

/// 重置 /Volumes 用例的数据盘 fixture（两者都被 .gitignore）：
/// data.img 清成 64MB 空盘（用例内首次 mkfs，卷名从 disk1 开始），
/// data2.img 清成 256MB 空盘（用例内 mkfs fat32）。必须在 `new Vm()` 之前
/// 调用——testlib 只在文件存在时才把盘挂上。
///
/// 必须**每轮重置**：上一轮改名会把卷名持久化进卷自身，留下 "data"，
/// 下一轮自动挂成 /Volumes/data，而用例按 disk1 判断 → 去格式化一个
/// 已挂载的卷 → 挂死（实测 240s 超时）。
function ensureVolumeFixtures() {
  const d1 = path.join(__dirname, 'fixtures', 'data.img');
  const d2f = path.join(__dirname, 'fixtures', 'data2.img');
  for (const [p, size] of [[d1, 64 * 1024 * 1024], [d2f, 256 * 1024 * 1024]]) {
    const fd = fs.openSync(p, 'w');
    fs.ftruncateSync(fd, size);
    fs.closeSync(fd);
  }
}

/// 给测试运行器做 5s 心跳：显示当前 VM 的串口长度/QEMU 状态/最后一行，
/// 避免 runner stdout 长时间"看起来静默"而分不清是在跑还是卡死。
function activeVmInfo() {
  const vms = Array.from(ACTIVE_VMS);
  if (vms.length === 0) return '(no VM)';
  return vms.map(vm => {
    const s = vm.serial();
    if (process.env.FORMA_SERIAL_TRACE === '1') {
      try { fs.writeFileSync(path.join(__dirname, `_serial_trace_${vm.port}.log`), s); } catch {}
    }
    const last = s.replace(/\r/g, '').split('\n').filter(x => x.trim()).slice(-1)[0] || '';
    const state = vm.exited ? (vm.exited() ? 'EXITED' : 'alive') : '?';
    return `serial=${s.length} qemu=${state} last=${JSON.stringify(last.slice(-120))}`;
  }).join(' | ');
}

module.exports = {
  Vm, sleep, waitScreen, waitScreenOrSerial, waitPrompt, waitText, waitVgaChange, stopAllVms, resetAllVms, AssertionError, assert,
  activeVmInfo, checkAlive,
  vgaHas: vgaHasNormalized, vgaNotHas: vgaNotHasNormalized, serialHas, noCrash,
  isPromptLine, promptOk,
  ensureVolumeFixtures, ROOT, QEMU,
};
