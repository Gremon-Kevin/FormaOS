// termfeat — 终端新特性端到端渲染验收（zsh 样式终端能力）。
//
// 不依赖键盘注入：程序内直接经标准输出流（fd1 → pty → tty → UCR 渲染 +
// 串口镜像）发出覆盖六个阶段的全部序列，验证整条链路：
//   ① 完整 SGR/颜色（16 色/亮色/256 色/真彩/属性位/默认重置）
//   ② OSC 标题（BEL 与 ST 两种终结）
//   ③ Alt Screen（?47/?1049）、DECSTBM 滚动区域、DECSCUSR 光标样式
//   ④ 扩展 CSI（G/d/s/u/E/F/S/T）
//   ⑤ zsh 字符图：box-drawing / block / braille
//
// 每个序列验证 write/flush 返回值；任一失败计数并打印 [FAIL]。
// 结束时统一复位（回主屏、默认样式、解除滚动区、默认光标），不污染 shell。
use std::io::Write;

fn main() {
    let out = std::io::stdout();
    let mut lock = out.lock();
    let mut fails = 0usize;

    // 命名序列：写成功并 flush，失败即计数。
    // 每个序列用 CSI s/u 包一层:光标定位类测试(d/G/E/F/滚动区)不会把
    // 后面的 [PASS] 写到别人头上——串口是干净的,屏幕也必须干净。
    let mut emit = |name: &str, seq: &[u8], fails: &mut usize| {
        // 字号切换会重排网格,不能把旧坐标的光标硬套到新网格上(会覆盖
        // 内容)。光标定位/屏幕状态类序列用 save/restore 隔离;SGR 与
        // 字符图序列本身要留下 B/D/I/U/F/R 等测试字形,不能覆盖。
        let guard = matches!(
            name,
            "csi G"
                | "csi d"
                | "csi s/u"
                | "csi E/F"
                | "csi S/T"
                | "decstbm"
                | "decscusr"
                | "alt screen 47"
                | "alt screen 1049"
        );
        let ok = {
            let mut good = true;
            if guard && lock.write_all(b"\x1b[s").is_err() {
                good = false;
            }
            if good && lock.write_all(seq).is_err() {
                good = false;
            }
            if good && guard && lock.write_all(b"\x1b[u").is_err() {
                good = false;
            }
            good && lock.flush().is_ok()
        };
        if ok {
            // 文本标记走串口镜像，便于判读；自身不影响渲染验证。
            let _ = writeln!(lock, "[PASS] {}", name);
        } else {
            let _ = writeln!(lock, "[FAIL] {}", name);
            *fails += 1;
        }
    };

    // ---------- ① 完整 SGR ----------
    emit("sgr reset", b"\x1b[0m", &mut fails);
    emit("sgr bold", b"\x1b[1mB\x1b[22m", &mut fails);
    emit("sgr dim", b"\x1b[2mD\x1b[22m", &mut fails);
    emit("sgr italic", b"\x1b[3mI\x1b[23m", &mut fails);
    emit("sgr underline", b"\x1b[4mU\x1b[24m", &mut fails);
    emit("sgr blink", b"\x1b[5mF\x1b[25m", &mut fails);
    emit("sgr reverse", b"\x1b[7mR\x1b[27m", &mut fails);
    emit("sgr fg 16", b"\x1b[31mred\x1b[39m", &mut fails);
    emit("sgr bg 16", b"\x1b[42mgreen\x1b[49m", &mut fails);
    emit("sgr bright fg", b"\x1b[94mhb\x1b[39m", &mut fails);
    emit("sgr bright bg", b"\x1b[104mhb\x1b[49m", &mut fails);
    emit("sgr 256 fg", b"\x1b[38;5;200mX\x1b[39m", &mut fails);
    emit("sgr 256 bg", b"\x1b[48;5;17mX\x1b[49m", &mut fails);
    emit("sgr truecolor fg", b"\x1b[38;2;10;20;30mX\x1b[39m", &mut fails);
    emit("sgr truecolor bg", b"\x1b[48;2;40;50;60mX\x1b[49m", &mut fails);

    // ---------- ② OSC 标题（BEL / ST） ----------
    emit("osc title bel", b"\x1b]0;Forma\x07", &mut fails);
    emit("osc title st", b"\x1b]2;Forma\x1b\\", &mut fails);

    // ---------- ③ Alt Screen / 滚动区 / 光标样式 ----------
    emit("alt screen 47", b"\x1b[?47h\x1b[?47l", &mut fails);
    emit("alt screen 1049", b"\x1b[?1049h\x1b[?1049l", &mut fails);
    emit("decstbm", b"\x1b[5;20r\x1b[r", &mut fails);
    emit("decscusr", b"\x1b[1 q\x1b[0 q", &mut fails);

    // ---------- ④ 扩展 CSI ----------
    emit("csi G", b"\x1b[5G", &mut fails);
    emit("csi d", b"\x1b[3d", &mut fails);
    emit("csi s/u", b"\x1b[s\x1b[u", &mut fails);
    emit("csi E/F", b"\x1b[2E\x1b[2F", &mut fails);
    emit("csi S/T", b"\x1b[?47h\x1b[2S\x1b[2T\x1b[?47l", &mut fails);

    // ---------- ⑤ zsh 字符图 ----------
    emit("box drawing", "box: ┌─┐│└┘\n".as_bytes(), &mut fails);
    emit("block elements", "block: ▀▄█■\n".as_bytes(), &mut fails);
    emit("braille", "braille: ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏\n".as_bytes(), &mut fails);

    // ---------- ⑥ 运行时字号(OSC 50;scale=N) ----------
    emit("font scale small", b"\x1b]50;scale=1\x07", &mut fails);
    emit("font scale large", b"\x1b]50;scale=3\x07", &mut fails);
    emit("font scale default", b"\x1b]50;scale=0\x07", &mut fails);

    // 统一复位：回主屏、默认样式、解除滚动区、默认光标。
    let _ = lock.write_all(b"\x1b[?1049l\x1b[0m\x1b[r\x1b[0 q\x1b]50;scale=0\x07");
    let _ = lock.flush();

    if fails == 0 {
        println!("termfeat: all green");
        std::process::exit(0);
    }
    println!("termfeat: FAIL count={}", fails);
    std::process::exit(1);
}
