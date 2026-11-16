// termstyle — 像素级样式验收(termfeat 只验证 write() 成功,是假阴性)。
//
// 在 Alt Screen 的固定网格上画一组样式/字符图样本,睡 3 秒等测试抓
// framebuffer,然后退回主屏。布局是固定的:
//   row 1: col0 反显 R | col2 红 R | col4 绿底 G | col6 下划线 U | col8 斜体 I
//   row 3: col0-5 ┌─┐│└┘ | col8-11 ▀▄█■ | col14-16 ⠋⠙⠹
//   row 5: TERMSTYLE: READY 标记(串口定位用)
use std::io::Write;
use std::time::Duration;

fn main() {
    let out = std::io::stdout();
    let mut lock = out.lock();

    // 独立画布:Alt Screen + 清屏 + home,不污染 shell 主屏。
    let _ = lock.write_all(b"\x1b[?1049h\x1b[2J\x1b[H\x1b[0m");

    // row 1: 样式样本(每格之间留一个空格,便于按格采样)。
    let _ = lock.write_all(b"\x1b[1;1H");
    let _ = lock.write_all(b"\x1b[7mR\x1b[27m"); // col0 反显
    let _ = lock.write_all(b" \x1b[31mR\x1b[39m"); // col2 红
    let _ = lock.write_all(b" \x1b[42mG\x1b[49m"); // col4 绿底
    let _ = lock.write_all(b" \x1b[4mU\x1b[24m"); // col6 下划线
    let _ = lock.write_all(b" \x1b[3mI\x1b[23m"); // col8 斜体
    let _ = lock.write_all(b" \x1b[0mI"); // col10 正常 I(斜体对比基线)
    let _ = lock.write_all(b" \x1b[5mF\x1b[25m"); // col12 闪烁
    let _ = lock.write_all(b" \x1b[1mB\x1b[22m"); // col14 粗体
    let _ = lock.write_all(b" \x1b[0mB"); // col16 正常 B
    let _ = lock.write_all(b" \x1b[2mD\x1b[22m"); // col18 半亮
    let _ = lock.write_all(b" \x1b[0mD"); // col20 正常 D
    let _ = lock.write_all(b"\x1b[0m");

    // row 3: 字符图(都是窄字符;字体是 1em 宽的字形会被横向压缩)。
    let _ = lock.write_all(b"\x1b[3;1H");
    let _ = lock.write_all("┌─┐│└┘".as_bytes()); // col0-5
    let _ = lock.write_all(b"  ");
    let _ = lock.write_all("▀▄█■".as_bytes()); // col8-11
    let _ = lock.write_all(b"  ");
    let _ = lock.write_all("⠋⠙⠹".as_bytes()); // col14-16

    // 串口标记:测试等到它再抓屏。
    let _ = lock.write_all(b"\x1b[5;1HTERMSTYLE: READY\n");
    let _ = lock.flush();
    std::thread::sleep(Duration::from_secs(5));

    // 回主屏,让 shell 继续。
    let _ = lock.write_all(b"\x1b[?1049l");
    let _ = lock.flush();
    println!("TERMSTYLE: DONE");
}
