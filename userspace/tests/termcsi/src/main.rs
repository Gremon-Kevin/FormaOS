// termcsi — 光标/滚动区/Alt Screen/字号 的像素级验收。
//
// termfeat 对这些只验证 write() 成功;这里在 Alt Screen 固定位置画标记,
// 由 JS 抓 PPM 校验“序列真的把光标/内容/网格改了”。阶段用串口标记同步:
//   TERMCSI: S       2S 区域上滚后(下一步会再滚,先单独抓一帧)
//   TERMCSI: CSI     位置类序列 + 2T + 光标 style 6(beam)
//   TERMCSI: BLOCK   光标 style 2(block)
//   TERMCSI: MAIN    退出 Alt Screen(主屏应恢复)
//   TERMCSI: SCALE1/3/0  字号切换后左上角整块 █ 的尺寸
use std::io::Write;
use std::time::Duration;

fn w<W: Write>(out: &mut W, b: &[u8]) {
    let _ = out.write_all(b);
}

fn marker<W: Write>(out: &mut W, text: &[u8]) {
    // 固定第 5 行,避开所有采样格;不加换行,避免滚动。
    w(out, b"\x1b[5;1H");
    w(out, text);
    let _ = out.flush();
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 发查询序列并读回 pty 输入侧的回复(DSR/DA 验收)。
fn query(lock: &mut std::io::StdoutLock<'_>, seq: &[u8], want: &[u8]) -> bool {
    let _ = lock.write_all(seq);
    let _ = lock.flush();
    let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
    if unsafe { libc::poll(&mut pfd, 1, 1000) } <= 0 {
        return false;
    }
    let mut buf = [0u8; 64];
    let n = unsafe { libc::read(0, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    n > 0 && buf[..n as usize].starts_with(want)
}

fn main() {
    let out = std::io::stdout();
    let mut lock = out.lock();

    // DSR / DA 查询:回复必须从 stdin 读回来(tty 写回 pty master)。
    let dsr = query(&mut lock, b"\x1b[6n", b"\x1b[");
    let da = query(&mut lock, b"\x1b[c", b"\x1b[?");
    if dsr {
        let _ = lock.write_all(b"TERMCSI: DSR-OK\r\n");
    }
    if da {
        let _ = lock.write_all(b"TERMCSI: DA-OK\r\n");
    }
    let _ = lock.flush();

    // Alt Screen + 清屏。
    w(&mut lock, b"\x1b[?1049h\x1b[2J\x1b[H\x1b[0m");

    // ---- 位置类序列(先画,区域滚动不会碰它们)----
    // CSI G(CHA):第 2 行、第 10 列写 G。
    w(&mut lock, b"\x1b[2;1H\x1b[10GG");
    // CSI d(VPA):第 15 行第 1 列写 D。
    w(&mut lock, b"\x1b[1G\x1b[15dD");
    // CSI E(CNL):从 5;6 下移 3 行到 8;1 写 E。
    w(&mut lock, b"\x1b[5;6H\x1b[3EE");
    // CSI F(CPL):从 12;6 上移 3 行到 9;1 写 F。
    w(&mut lock, b"\x1b[12;6H\x1b[3FF");
    // CSI s/u:17;3 写 A,保存,CUP 18;20,恢复,再写 B(B 应回到 17;4)。
    w(&mut lock, b"\x1b[17;3HA\x1b[s\x1b[18;20H\x1b[uB");
    // Alt Screen 标记:第 1 行第 80 列 Z(主屏该格为空)。
    w(&mut lock, b"\x1b[1;80HZ");

    // ---- DECSTBM + S(2):区域 18..21;S 在 20;1,区域外 O 在 23;1 ----
    w(&mut lock, b"\x1b[18;21r\x1b[20;1HS\x1b[23;1HO\x1b[21;1H\x1b[2S");
    marker(&mut lock, b"TERMCSI: S");
    pause(1200);

    // ---- T(2):同一区域;T 在 18;6 -> 20;6 ----
    w(&mut lock, b"\x1b[18;6HT\x1b[21;1H\x1b[2T");
    w(&mut lock, b"\x1b[r"); // 解除滚动区

    // beam 光标(style 6)放在 10;10。先打阶段标记(会移动光标),
    // 再把光标放到采样格,测试端等 300ms 后抓屏。
    marker(&mut lock, b"TERMCSI: CSI");
    w(&mut lock, b"\x1b[10;10H\x1b[6 q\x1b[0m");
    let _ = lock.flush();
    pause(2000);

    // ---- 光标 block(style 2),同一格 ----
    marker(&mut lock, b"TERMCSI: BLOCK");
    w(&mut lock, b"\x1b[10;10H\x1b[2 q");
    let _ = lock.flush();
    pause(1200);
    w(&mut lock, b"\x1b[0 q");

    // ---- 退出 Alt Screen:主屏应恢复(第 1 行第 80 列的 Z 必须消失)----
    w(&mut lock, b"\x1b[?1049l");
    marker(&mut lock, b"TERMCSI: MAIN");
    pause(1200);

    // ---- IL/DL/ICH/DCH/ECH 最终状态验收 ----
    w(&mut lock, b"\x1b[?1049h\x1b[2J\x1b[H");
    // row0: ABCDE -> ICH(2)@1 -> DCH(1)@1 -> ECH(1)@0 => "  BCDE"
    w(&mut lock, b"ABCDE");
    w(&mut lock, b"\x1b[1;2H\x1b[2@");
    w(&mut lock, b"\x1b[1;2H\x1b[1P");
    w(&mut lock, b"\x1b[1;1H\x1b[1X");
    // row4: XYZ -> IL(1) 下移 -> DL(1) 复原
    w(&mut lock, b"\x1b[10;1HXYZ");
    w(&mut lock, b"\x1b[10;1H\x1b[1L");
    w(&mut lock, b"\x1b[10;1H\x1b[1M");
    marker(&mut lock, b"TERMCSI: EDIT");
    pause(1500);
    w(&mut lock, b"\x1b[?1049l");

    // ---- 字号:每次清屏后左上角画整块 █,JS 用其像素尺寸校验网格 ----
    w(&mut lock, b"\x1b[?1049h");
    for (scale, tag) in [
        (1u32, &b"TERMCSI: SCALE1"[..]),
        (3, &b"TERMCSI: SCALE3"[..]),
        (0, &b"TERMCSI: SCALE0"[..]),
    ] {
        let mut osc = [0u8; 24];
        let mut n = 0usize;
        n += copy(&mut osc[n..], b"\x1b]50;scale=");
        n += num(&mut osc[n..], scale);
        osc[n] = 0x07;
        n += 1;
        w(&mut lock, &osc[..n]);
        w(&mut lock, b"\x1b[2J\x1b[H\x1b[1;1H");
        w(&mut lock, "█".as_bytes());
        marker(&mut lock, tag);
        pause(1500);
    }
    w(&mut lock, b"\x1b[?1049l");
    w(&mut lock, b"\r\nTERMCSI: DONE\r\n");
}

fn copy(dst: &mut [u8], src: &[u8]) -> usize {
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
    n
}

fn num(dst: &mut [u8], mut v: u32) -> usize {
    let mut tmp = [0u8; 10];
    let mut n = 0usize;
    if v == 0 {
        tmp[0] = b'0';
        n = 1;
    } else {
        while v > 0 {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
    }
    let mut o = 0usize;
    while n > 0 && o < dst.len() {
        n -= 1;
        dst[o] = tmp[n];
        o += 1;
    }
    o
}
