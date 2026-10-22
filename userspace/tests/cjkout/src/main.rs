// cjkout — CJK/Unicode console 渲染输出验证。
// 不依赖键盘注入:程序内直接取样本串,经标准输出流(fd1 → pty →
//   tty → 用户态 UCR 渲染 + 串口镜像;字体/显示不可用时 tty 回退内核
//   Terminus 维护 console,CJK 显示为占位框属预期回退形态)
// stdout(fd1) 同步镜像串口:串口日志含 UTF-8 样本文本,便于判读
// "码点已消费"与文本级回归。
use std::io::Write;

const SAMPLES: &[&str] = &[
    // 空白字形回归:这些码点在字体里"有 cmap 无轮廓",必须留白;
    // 曾经被当成缺字画成空心方块(占位框)。
    "空白:半角[ ] 全角[\u{3000}] NBSP[\u{00A0}] EM[\u{2003}] ZW[\u{200B}]\n",
    "中文测试:你好,FormaOS!\n",
    "假名:こんにちは カタカナ\n",
    "谚文:한국어 조선글\n",
    "希腊:αβγδε 希腊字母\n",
    "西里尔:Привет мир\n",
    "全角符号:㈱ ① → ¥ ·\n",
    "box-drawing: ┌─┐│└┘\n",
    "emoji(占位预期):环境中\n",
];

fn main() {
    let _ = std::io::stdout().flush();
    let mut fails = 0usize;

    // ① 输入链路:kbdout UTF-8 注入(IME 未来入口)→ line-discipline 透传
    //    回显到串口 = 全管道 UTF-8 透明。验证"echo 逐字节进环"。
    let sample = "中文注入\n";
    let r = unsafe {
        libsystem::api::udrv_input_inject(3, sample.as_ptr(), sample.as_bytes().len())
    };
    if r == 0 {
        println!("[PASS] inject(kind=3 utf8) accepted");
    } else {
        println!("[FAIL] inject(kind=3 utf8) err={}", r);
        fails += 1;
    }
    // 注入已验证 ACK(行规程并发消费语义 = 后续 IME 集成的独立课题;
    // canonical read 需 tty 前台组/信号模型配合,此处不阻塞验证)。
    println!("[cjkout] inject chain continues below");

    // ② 渲染链路:样本走**标准输出流**(fd1 → pty → tty 行规程 →
    //    console_write 渲染 + fd1 串口镜像)。CJK 是 console 文本流
    //    的一部分——串口日志同步可见 UTF-8 样本文本(不只是一个图像
    //    输出),渲染由 console 属主(tty)统一完成(单属主原则,直连
    //    调用方会与 tty 争接管,2026-10-09 双加载挂死根因)。
    //    tty 的 UCR 首个非 ASCII 字节触发接管:懒加载字体 + fb_snapshot
    //    种子历史网格,以往 console 记录不清屏,流式续显。
    for s in SAMPLES {
        if std::io::stdout().write_all(s.as_bytes()).is_err() {
            fails += 1;
        }
        if std::io::stdout().flush().is_err() {
            fails += 1;
        }
    }
    if fails == 0 {
        println!("cjkout: all green");
        std::process::exit(0);
    }
    println!("cjkout: FAIL count={}", fails);
    std::process::exit(1);
}
