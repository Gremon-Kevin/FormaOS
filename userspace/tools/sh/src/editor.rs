// sh 行编辑器:逐字节解析输入,支持 VT100/CSI 转义序列与
// Ctrl-A/E/U/K/W/L/C 行编辑。转义序列的字节可能分多次 read 到达
// (pty raw 模式按"当前可读"返回),必须逐字节读取 + 截止窗口,
// 不能一次 read 多字节——那是方向键残留 "A/B/D" 字符的根因。
use crate::io;
use crate::history;
use crate::utils;
// now_ms 统一来自 libsystem::util(2026-10-21 去重:此前与 init/sysmgr/
// login 各自手抄同一实现)。
use libsystem::util::now_ms;

pub const MAX_LEN: usize = 512;

/// ESC 序列后续字节的截止窗口(毫秒):超时视为孤立 ESC 键。
const ESC_DEADLINE_MS: u64 = 50;

/// 会话结束取证（0005 §12.70）。
///
/// 走 **SYS_UDRV_DBG_PRINT**（内核直写串口）而不是 fd1/console：
///   * fd1 可能已经坏了（pty 写端被关），走 pty 的诊断会**一起消失**；
///   * `sys_console_write` 只落 framebuffer，不进串口（第一次取证就踩了）。
/// 这条只在会话结束的异常路径上用，正常路径零开销。
fn diag(msg: &[u8]) {
    unsafe { libsystem::api::udrv_dbg_print(msg.as_ptr(), msg.len() as u32) };
}

/// 读一个字节。deadline=None 时无限等待;Some(t) 到期返回 None。
/// n<0 = 暂无数据(pty 非阻塞),睡 2ms 重试;n==0 = EOF。
fn read_byte(deadline: Option<u64>) -> Option<u8> {
    // 瞬时 EOF 计数（0005 §12.79.A3）：pty 的 master 侧引用计数偶发掉到 0
    // 时，slave 的 read 会返回 0——这不是"终端真的关了"，但旧实现立刻结束
    // 会话（现象：shell 在回显命令途中消失，连取证都来不及打）。
    // 连续 1s（100 次 × 10ms）都拿到 0 才认为是真关闭。
    static EOF_HITS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    loop {
        let mut ch = [0u8; 1];
        let n = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            EOF_HITS.store(0, core::sync::atomic::Ordering::Relaxed);
            return Some(ch[0]);
        }
        if n == 0 {
            let hits = EOF_HITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
            if hits == 1 {
                crate::io::puts(b"\r\n[sh] transient EOF on stdin (fd1)\n");
                diag(b"\r\n[sh] session end: read(0) returned 0 (EOF)\n");
            }
            if hits < 100 {
                let ts = libc::timespec { tv_sec: 0, tv_nsec: 10_000_000 };
                unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
                continue;
            }
            return None; // 持续 1s 的真 EOF(pty 关闭)
        }
        if let Some(d) = deadline {
            if now_ms() >= d {
                return None;
            }
        }
        let ts = libc::timespec { tv_sec: 0, tv_nsec: 2_000_000 };
        unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
    }
}

pub struct LineEditor {
    pub buf: [u8; MAX_LEN],
    pub len: usize,
    pub cursor: usize,
    /// 历史导航状态：None=自由编辑，Some(i)=正在查看第 i 条历史（0=最新）
    hist_idx: Option<usize>,
    /// 进入历史导航前保存的编辑内容
    saved_buf: [u8; MAX_LEN],
    saved_len: usize,
}

impl LineEditor {
    pub fn new() -> Self {
        Self {
            buf: [0; MAX_LEN],
            len: 0,
            cursor: 0,
            hist_idx: None,
            saved_buf: [0; MAX_LEN],
            saved_len: 0,
        }
    }

    pub fn insert(&mut self, c: u8) {
        if self.len >= MAX_LEN || self.cursor >= MAX_LEN {
            return;
        }
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, self.cursor + 1);
            self.len += 1;
        } else {
            self.len = self.cursor + 1;
        }
        self.buf[self.cursor] = c;
        self.cursor += 1;
    }

    /// 删除光标处字符(Del 键)。
    pub fn delete_at_cursor(&mut self) {
        if self.cursor >= self.len {
            return;
        }
        self.buf.copy_within(self.cursor + 1..self.len, self.cursor);
        self.len -= 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, self.cursor - 1);
        }
        self.cursor -= 1;
        self.len -= 1;
    }

    /// 删除光标前一个词(Ctrl-W):跳过紧邻空白,再吃掉连续非空白。
    pub fn backspace_word(&mut self) {
        let mut i = self.cursor;
        while i > 0 && (self.buf[i - 1] == b' ' || self.buf[i - 1] == b'\t') {
            i -= 1;
        }
        while i > 0 && self.buf[i - 1] != b' ' && self.buf[i - 1] != b'\t' {
            i -= 1;
        }
        if i < self.cursor {
            self.buf.copy_within(self.cursor..self.len, i);
            self.len -= self.cursor - i;
            self.cursor = i;
        }
    }

    /// Alt-B：光标向左移动一个词（先跳空白，再跳非空白到词首）。
    pub fn move_word_left(&mut self) {
        let mut i = self.cursor;
        while i > 0 && (self.buf[i - 1] == b' ' || self.buf[i - 1] == b'\t') {
            i -= 1;
        }
        while i > 0 && self.buf[i - 1] != b' ' && self.buf[i - 1] != b'\t' {
            i -= 1;
        }
        self.cursor = i;
    }

    /// Alt-F：光标向右移动一个词（先跳非空白到词尾，再跳空白到下一词首）。
    pub fn move_word_right(&mut self) {
        let mut i = self.cursor;
        while i < self.len && self.buf[i] != b' ' && self.buf[i] != b'\t' {
            i += 1;
        }
        while i < self.len && (self.buf[i] == b' ' || self.buf[i] == b'\t') {
            i += 1;
        }
        self.cursor = i;
    }

    /// Alt-D：删除光标到下一个词尾之间的字符。
    pub fn delete_word_right(&mut self) {
        let start = self.cursor;
        let mut i = start;
        while i < self.len && self.buf[i] != b' ' && self.buf[i] != b'\t' {
            i += 1;
        }
        while i < self.len && (self.buf[i] == b' ' || self.buf[i] == b'\t') {
            i += 1;
        }
        if i > start {
            self.buf.copy_within(i..self.len, start);
            self.len -= i - start;
        }
    }

    pub fn cursor_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        true
    }

    pub fn cursor_right(&mut self) -> bool {
        if self.cursor >= self.len {
            return false;
        }
        self.cursor += 1;
        true
    }

    pub fn go_home(&mut self) -> usize {
        let n = self.cursor;
        self.cursor = 0;
        n
    }

    pub fn go_end(&mut self) -> usize {
        let n = self.len - self.cursor;
        self.cursor = self.len;
        n
    }

    /// Ctrl-U:清空整行。
    pub fn clear_all(&mut self) {
        self.len = 0;
        self.cursor = 0;
    }

    /// Ctrl-K:删除光标到行尾。
    pub fn kill_to_end(&mut self) {
        self.len = self.cursor;
    }

    /// 用 \r + ESC[K 清行后重绘全部内容,光标挪回正确位置。
    /// 供中段编辑/历史导航/补全列举后使用;行尾追加的正常输入
    /// 仍走逐字符 echo 快路径,不经过这里。
    pub fn redraw_line(&self, prompt: &[u8]) {
        io::puts(b"\r\x1b[K");
        io::puts(prompt);
        crate::highlight::write_highlighted(&self.buf[..self.len]);
        if self.len > self.cursor {
            let mut mv = [0u8; 12];
            let n = utils::fmt_esc_n(self.len - self.cursor, b'D', &mut mv);
            io::puts(&mv[..n]);
        }
    }

    fn load_history_entry(&mut self, idx: usize, prompt: &[u8]) {
        let mut tmp = [0u8; MAX_LEN];
        let n = history::hist_get(idx, &mut tmp);
        self.len = n;
        self.cursor = n;
        self.buf[..n].copy_from_slice(&tmp[..n]);
        self.redraw_line(prompt);
    }

    /// 上键：回到上一条历史
    fn history_prev(&mut self, prompt: &[u8]) {
        let count = history::hist_count();
        if count == 0 {
            return;
        }
        if self.hist_idx.is_none() {
            // 首次进入历史：保存当前编辑内容
            self.saved_buf[..self.len].copy_from_slice(&self.buf[..self.len]);
            self.saved_len = self.len;
        }
        let cur = self.hist_idx.unwrap_or(usize::MAX);
        let next = if cur == usize::MAX { 0 } else { cur + 1 };
        let idx = if next >= count { count - 1 } else { next };
        self.hist_idx = Some(idx);
        self.load_history_entry(idx, prompt);
    }

    /// 下键：回到下一条历史
    fn history_next(&mut self, prompt: &[u8]) {
        let Some(cur) = self.hist_idx else { return };
        if cur == 0 {
            // 已回到最新，恢复原始编辑内容(必须重绘:屏幕上还是最后一条
            // 历史命令,不重绘会让后续编辑全部"看不见",像卡死)。
            self.len = self.saved_len;
            self.cursor = self.saved_len;
            self.buf[..self.saved_len].copy_from_slice(&self.saved_buf[..self.saved_len]);
            self.hist_idx = None;
            self.redraw_line(prompt);
        } else {
            self.hist_idx = Some(cur - 1);
            self.load_history_entry(cur - 1, prompt);
        }
    }

    /// PgUp:历史往前翻 5 条;PgDn:往后翻 5 条。
    fn history_page(&mut self, prompt: &[u8], forward: bool) {
        let Some(cur) = self.hist_idx else {
            if !forward {
                self.history_prev(prompt);
            }
            return;
        };
        if forward {
            if cur == 0 {
                self.history_next(prompt);
            } else {
                let idx = cur.saturating_sub(5);
                self.hist_idx = Some(idx);
                self.load_history_entry(idx, prompt);
            }
        } else {
            let count = history::hist_count();
            let idx = (cur + 5).min(count - 1);
            self.hist_idx = Some(idx);
            self.load_history_entry(idx, prompt);
        }
    }

    /// 用户输入普通字符时，退出历史导航模式
    fn exit_history(&mut self) {
        self.hist_idx = None;
    }
}

/// 解析 ESC 后的 CSI/SS3 序列,返回按键事件。
/// 字节逐个读取(可能分多次到达),带截止窗口;未知序列消费到
/// 终止字节(0x40-0x7E)后返回 None。
#[derive(Clone, Copy, PartialEq)]
enum CsiKey {
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Delete,
    PgUp,
    PgDn,
}

/// ESC 后第二个字节起的统一解析：CSI/SS3 走方向/编辑键，
/// 普通字节作为 Alt+键 事件返回。
enum EscKey {
    Csi(CsiKey),
    Alt(u8),
}

fn read_esc() -> Option<EscKey> {
    let deadline = now_ms() + ESC_DEADLINE_MS;
    // 第二个字节:'['(CSI)或 'O'(SS3)，否则为 Alt+普通字节
    let kind = read_byte(Some(deadline))?;
    if kind != b'[' && kind != b'O' {
        return Some(EscKey::Alt(kind));
    }
    read_csi_rest(kind).map(EscKey::Csi)
}

fn read_csi_rest(kind: u8) -> Option<CsiKey> {
    let deadline = now_ms() + ESC_DEADLINE_MS;
    let mut params = [0u8; 8];
    let mut nparams = 0usize;
    loop {
        let b = read_byte(Some(deadline))?;
        if (0x40..=0x7E).contains(&b) {
            // 终止字节
            return match b {
                b'A' => Some(CsiKey::Up),
                b'B' => Some(CsiKey::Down),
                b'C' => Some(CsiKey::Right),
                b'D' => Some(CsiKey::Left),
                b'H' => Some(CsiKey::Home),
                b'F' => Some(CsiKey::End),
                b'~' => match params.first().copied().unwrap_or(0) {
                    1 | 7 => Some(CsiKey::Home),
                    3 => Some(CsiKey::Delete),
                    4 | 8 => Some(CsiKey::End),
                    5 => Some(CsiKey::PgUp),
                    6 => Some(CsiKey::PgDn),
                    _ => None,
                },
                _ => None,
            };
        }
        if b.is_ascii_digit() && nparams < params.len() {
            // 数字参数(十进制累积,仅取首个参数值)
            let slot = &mut params[nparams];
            *slot = slot.wrapping_mul(10).wrapping_add(b - b'0');
            if *slot > 99 {
                nparams += 1; // 防溢出,推进槽
            }
        } else if b == b';' && nparams < params.len() {
            nparams += 1;
        }
        // 其他中间字节(如 '?')忽略
    }
}

/// 行读取。返回 Ok(len) 正常;Err(()) EOF(pty 关闭)。
pub fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> Result<usize, ()> {
    ed.len = 0;
    ed.cursor = 0;
    // 栈哨兵（临时取证，0005 §12.79.A2）：回显路径上的越界写会先打穿这里。
    // 用 black_box 保证它真的落在栈帧上（否则会被常量折叠掉）。
    const CANARY: [u64; 4] = [
        0x1122_3344_5566_7788,
        0x99aa_bbcc_ddee_ff00,
        0x0f0e_0d0c_0b0a_0908,
        0xdead_beef_cafe_f00d,
    ];
    let canary: [u64; 4] = core::hint::black_box(CANARY);
    let check = |c: &[u64; 4]| -> bool {
        c[0] == CANARY[0] && c[1] == CANARY[1] && c[2] == CANARY[2] && c[3] == CANARY[3]
    };
    ed.hist_idx = None;
    ed.saved_len = 0;
    io::puts(prompt);
    loop {
        let Some(c) = read_byte(None) else {
            return Err(());
        };
        if !check(&canary) {
            crate::io::puts(b"\r\n[sh] STACK SMASH in read_line (fd1)\r\n");
            diag(b"\r\n[sh] STACK SMASH in read_line\r\n");
            return Err(());
        }
        match c {
            b'\n' | b'\r' => {
                io::puts(b"\r\n");
                break;
            }
            0x09 => crate::completion::tab_complete(ed, prompt),
            8 | 127 => {
                if ed.cursor > 0 {
                    let mid = ed.cursor < ed.len;
                    ed.backspace();
                    if mid {
                        ed.redraw_line(prompt);
                    } else {
                        io::puts(b"\x08 \x08");
                    }
                }
            }
            // Ctrl-C:放弃当前行,出新提示符(main 循环 len==0 → 新 prompt)
            0x03 => {
                io::puts(b"^C\r\n");
                ed.len = 0;
                ed.cursor = 0;
                break;
            }
            // Ctrl-D:行首 → EOF 退出会话;非行首 → 删除光标处字符。
            0x04 => {
                if ed.len == 0 {
                    // 同 read(0)==0 的取证：^D 在行首也会**静默**结束会话。
                    diag(b"\r\n[sh] session end: ^D at line start\n");
                    return Err(());
                }
                if ed.cursor < ed.len {
                    ed.delete_at_cursor();
                    ed.redraw_line(prompt);
                }
            }
            0x01 => {
                // Ctrl-A 行首
                let n = ed.go_home();
                if n > 0 {
                    let mut mv = [0u8; 12];
                    let m = utils::fmt_esc_n(n, b'D', &mut mv);
                    io::puts(&mv[..m]);
                }
            }
            0x05 => {
                // Ctrl-E 行尾
                let n = ed.go_end();
                for _ in 0..n {
                    io::puts(b"\x1b[C");
                }
            }
            0x0b => {
                // Ctrl-K 删到行尾
                ed.kill_to_end();
                io::puts(b"\x1b[K");
            }
            0x15 => {
                // Ctrl-U 清行
                ed.clear_all();
                ed.redraw_line(prompt);
            }
            0x17 => {
                // Ctrl-W 删前一个词
                let old_cur = ed.cursor;
                ed.backspace_word();
                let removed = old_cur - ed.cursor;
                if removed > 0 {
                    if ed.cursor < ed.len {
                        ed.redraw_line(prompt);
                    } else {
                        for _ in 0..removed {
                            io::puts(b"\x08 \x08");
                        }
                    }
                }
            }
            0x0c => {
                // Ctrl-L 清屏重绘
                io::puts(b"\x1b[2J\x1b[H");
                ed.redraw_line(prompt);
            }
            0x1b => {
                // ESC：统一解析 CSI/SS3 序列或 Alt+普通字节（逐字节+截止窗口）
                match read_esc() {
                    Some(EscKey::Csi(CsiKey::Up)) => ed.history_prev(prompt),
                    Some(EscKey::Csi(CsiKey::Down)) => ed.history_next(prompt),
                    Some(EscKey::Csi(CsiKey::Right)) => {
                        if ed.cursor_right() {
                            io::puts(b"\x1b[C");
                        }
                    }
                    Some(EscKey::Csi(CsiKey::Left)) => {
                        if ed.cursor_left() {
                            io::puts(b"\x08");
                        }
                    }
                    Some(EscKey::Csi(CsiKey::Home)) => {
                        let n = ed.go_home();
                        if n > 0 {
                            let mut mv = [0u8; 12];
                            let m = utils::fmt_esc_n(n, b'D', &mut mv);
                            io::puts(&mv[..m]);
                        }
                    }
                    Some(EscKey::Csi(CsiKey::End)) => {
                        let n = ed.go_end();
                        for _ in 0..n {
                            io::puts(b"\x1b[C");
                        }
                    }
                    Some(EscKey::Csi(CsiKey::Delete)) => {
                        if ed.cursor < ed.len {
                            ed.delete_at_cursor();
                            ed.redraw_line(prompt);
                        }
                    }
                    Some(EscKey::Csi(CsiKey::PgUp)) => ed.history_page(prompt, false),
                    Some(EscKey::Csi(CsiKey::PgDn)) => ed.history_page(prompt, true),
                    Some(EscKey::Alt(b)) => match b {
                        b'b' => { ed.move_word_left(); ed.redraw_line(prompt); }
                        b'f' => { ed.move_word_right(); ed.redraw_line(prompt); }
                        b'd' => { ed.delete_word_right(); ed.redraw_line(prompt); }
                        _ => {}
                    },
                    None => {}
                }
            }
            c if (0x20..=0x7E).contains(&c) => {
                ed.exit_history();
                let mid = ed.cursor < ed.len;
                ed.insert(c);
                if mid {
                    ed.redraw_line(prompt);
                } else {
                    io::puts(&[c]);
                }
            }
            _ => {}
        }
    }
    Ok(ed.len)
}
