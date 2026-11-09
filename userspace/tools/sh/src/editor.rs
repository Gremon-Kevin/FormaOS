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
// 转义序列后续字节的等待窗口。实机 TCG 繁忙调度下 50ms 偶发超时,
// 导致方向键被当孤立 ESC 丢弃;放宽到 120ms 更稳,且不影响正常输入。
const ESC_DEADLINE_MS: u64 = 120;

/// 输入缓冲：一次 read 拿一批，逐字节消费。
///
/// 逐字节 read 在交互输入下没问题，但粘贴/串口注入一行 100 字符就是
/// 100 次系统调用。内核 stream read 会"有多少给多少"，所以读 256B 不会
/// 为了凑满而阻塞。
static mut IN_BUF: [u8; 256] = [0; 256];
static mut IN_POS: usize = 0;
static mut IN_LEN: usize = 0;
/// pty 偶发在 master 引用短暂归零时给 read() 返回 0；连续 0 才认 EOF。
static mut EOF_RETRIES: u32 = 0;

/// 读一个字节。deadline=None 时无限等待;Some(t) 到期返回 None。
/// n<0 = 暂无数据(pty 非阻塞),睡 2ms 重试;n==0 = EOF。
fn read_byte(deadline: Option<u64>) -> Option<u8> {
    loop {
        unsafe {
            if IN_POS < IN_LEN {
                let b = IN_BUF[IN_POS];
                IN_POS += 1;
                return Some(b);
            }
        }
        let n = unsafe {
            libc::read(
                0,
                IN_BUF.as_mut_ptr() as *mut libc::c_void,
                IN_BUF.len(),
            )
        };
        if n > 0 {
            unsafe {
                IN_POS = 0;
                IN_LEN = n as usize;
                EOF_RETRIES = 0;
            }
            continue;
        }
        if n == 0 {
            // 真正的 EOF（pty 关闭/会话结束）才退出；pty master 引用短暂
            // 归零时 read 可能偶发返回 0，直接退出会让 shell 在输入中途
            // 凭空消失（实测 shfeat 第一条管道命令打到一半 login 重启）。
            if deadline.is_some() {
                return None;
            }
            unsafe {
                EOF_RETRIES += 1;
                if EOF_RETRIES > 50 {
                    return None;
                }
            }
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 2_000_000 };
            unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
            continue;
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
    /// kill-ring:最近一次被杀掉的文本(Ctrl-K/U/W 累积)
    kill_ring: Vec<u8>,
    /// undo 快照栈:(内容, 长度, 光标)
    undo: Vec<(Vec<u8>, usize, usize)>,
    /// 当前是否处于"连续输入"快照组：组内不再压新快照。
    /// 以前每个字符 clone 整行，长命令会做 O(n²) 次分配/拷贝。
    snap_group: bool,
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
            kill_ring: Vec::new(),
            undo: Vec::new(),
            snap_group: false,
        }
    }

    /// 保存当前状态用于 undo。连续输入（同一快照组）只压一次。
    pub fn snapshot(&mut self) {
        if self.snap_group {
            return;
        }
        let snap = (self.buf[..self.len].to_vec(), self.len, self.cursor);
        self.undo.push(snap);
        if self.undo.len() > 64 {
            self.undo.remove(0);
        }
        self.snap_group = true;
    }

    /// 结束当前快照组：下一次 snapshot 会重新压栈。
    pub fn snapshot_break(&mut self) {
        self.snap_group = false;
    }

    /// Ctrl+_:撤销到上一快照。
    pub fn undo_last(&mut self) -> bool {
        self.snap_group = false;
        if let Some((b, l, cur)) = self.undo.pop() {
            self.buf[..b.len()].copy_from_slice(&b);
            self.len = l;
            self.cursor = cur;
            true
        } else {
            false
        }
    }

    /// Ctrl+Y:在光标处粘贴 kill-ring。
    pub fn yank(&mut self) {
        let k = self.kill_ring.clone();
        for c in k {
            if !self.insert(c) {
                break;
            }
        }
    }

    /// 插入一个字节；返回 false 表示已达上限（调用方不应回显）。
    pub fn insert(&mut self, c: u8) -> bool {
        if self.len >= MAX_LEN || self.cursor >= MAX_LEN {
            return false;
        }
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, self.cursor + 1);
            self.len += 1;
        } else {
            self.len = self.cursor + 1;
        }
        self.buf[self.cursor] = c;
        self.cursor += 1;
        true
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

    /// Ctrl-U:清空整行(内容进 kill-ring)。
    pub fn clear_all(&mut self) {
        self.kill_ring = self.buf[..self.len].to_vec();
        self.len = 0;
        self.cursor = 0;
    }

    /// Ctrl-K:删除光标到行尾(被删内容进 kill-ring)。
    pub fn kill_to_end(&mut self) {
        self.kill_ring = self.buf[self.cursor..self.len].to_vec();
        self.len = self.cursor;
    }

    /// 用 \r + ESC[K 清行后重绘全部内容,光标挪回正确位置。
    /// 供中段编辑/历史导航/补全列举后使用;行尾追加的正常输入
    /// 仍走逐字符 echo 快路径,不经过这里。
    pub fn redraw_line(&self, prompt: &[u8]) {
        // 一次 write 完成清行 + prompt + 高亮 + 光标回退：此前按 token
        // 逐个 io::puts，一次重绘几十次系统调用。
        let mut out = Vec::with_capacity(prompt.len() + self.len + 32);
        out.extend_from_slice(b"\r\x1b[K");
        out.extend_from_slice(prompt);
        crate::highlight::push_highlighted(&mut out, &self.buf[..self.len]);
        if self.len > self.cursor {
            let mut mv = [0u8; 12];
            let n = utils::fmt_esc_n(self.len - self.cursor, b'D', &mut mv);
            out.extend_from_slice(&mv[..n]);
        }
        io::puts(&out);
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

/// 统一 ESC 事件:在 Csi/Alt 之外识别 bracketed paste 的 200/201。
enum EscEvent {
    Csi(CsiKey),
    Alt(u8),
    PasteStart,
    PasteEnd,
}

fn read_esc_event() -> Option<EscEvent> {
    let deadline = now_ms() + ESC_DEADLINE_MS;
    let kind = read_byte(Some(deadline))?;
    if kind != b'[' && kind != b'O' {
        return Some(EscEvent::Alt(kind));
    }
    if kind == b'[' {
        // 参数用固定数组：方向键是最频繁的按键，不能每按一次分配一个 Vec。
        let mut bytes = [0u8; 8];
        let mut nbytes = 0usize;
        let term;
        loop {
            let b = read_byte(Some(deadline))?;
            if (0x40..=0x7e).contains(&b) {
                term = b;
                break;
            }
            if nbytes < bytes.len() {
                bytes[nbytes] = b;
                nbytes += 1;
            }
        }
        let mut num = 0u32;
        for &b in bytes[..nbytes].iter().take_while(|c| c.is_ascii_digit()) {
            num = num.saturating_mul(10) + (b - b'0') as u32;
        }
        if term == b'~' && num == 200 {
            return Some(EscEvent::PasteStart);
        }
        if term == b'~' && num == 201 {
            return Some(EscEvent::PasteEnd);
        }
        return Some(map_csi(term, num));
    }
    read_csi_rest(kind).map(EscEvent::Csi)
}

fn map_csi(term: u8, num: u32) -> EscEvent {
    match term {
        b'A' => EscEvent::Csi(CsiKey::Up),
        b'B' => EscEvent::Csi(CsiKey::Down),
        b'C' => EscEvent::Csi(CsiKey::Right),
        b'D' => EscEvent::Csi(CsiKey::Left),
        b'H' => EscEvent::Csi(CsiKey::Home),
        b'F' => EscEvent::Csi(CsiKey::End),
        b'~' => match num {
            1 | 7 => EscEvent::Csi(CsiKey::Home),
            3 => EscEvent::Csi(CsiKey::Delete),
            4 | 8 => EscEvent::Csi(CsiKey::End),
            5 => EscEvent::Csi(CsiKey::PgUp),
            6 => EscEvent::Csi(CsiKey::PgDn),
            _ => EscEvent::Csi(CsiKey::Right),
        },
        _ => EscEvent::Csi(CsiKey::Right),
    }
}

fn read_csi_rest(_kind: u8) -> Option<CsiKey> {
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
/// Ctrl-C 取消信号:read_line 返回 Ok(LINE_CANCEL),区别于空行(Ok(0))与 EOF(Err)。
pub const LINE_CANCEL: usize = usize::MAX;

pub fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> Result<usize, ()> {
    ed.len = 0;
    ed.cursor = 0;
    ed.hist_idx = None;
    ed.saved_len = 0;
    ed.snapshot_break();
    io::puts(prompt);
    loop {
        let Some(c) = read_byte(None) else {
            return Err(());
        };
        // 非可打印键结束当前 undo 快照组：连续输入只压一次，光标移动/
        // 退格/补全等动作之后重新压栈。
        if !(0x20..=0x7e).contains(&c) {
            ed.snapshot_break();
        }
        match c {
            b'\n' | b'\r' => {
                // 提交前先复位属性:增量着色可能使行末仍处于高亮颜色,
                // 不 reset 会让命令的输出继承该颜色。输出本身不应被高亮。
                io::puts(b"\x1b[0m\r\n");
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
                // 明确返回取消信号,让交互块收集能据此中断,而不是当空行继续。
                return Ok(LINE_CANCEL);
            }
            // Ctrl-D:行首 → EOF 退出会话;非行首 → 删除光标处字符。
            0x04 => {
                if ed.len == 0 {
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
                // Ctrl-E 行尾（一次 ESC[nC，而不是每列一次 write）
                let n = ed.go_end();
                if n > 0 {
                    let mut mv = [0u8; 12];
                    let m = utils::fmt_esc_n(n, b'C', &mut mv);
                    io::puts(&mv[..m]);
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
            0x19 => {
                // Ctrl-Y:回粘 kill-ring
                ed.snapshot();
                ed.yank();
                ed.redraw_line(prompt);
            }
            0x1f => {
                // Ctrl+_:撤销
                if ed.undo_last() {
                    ed.redraw_line(prompt);
                }
            }
            0x12 => {
                // Ctrl-R:反向历史搜索
                reverse_search(ed, prompt);
            }
            0x1b => {
                // 优先识别 bracketed paste,其余按 CSI/Alt 处理
                match read_esc_event() {
                    Some(EscEvent::PasteStart) => {
                        // 收集粘贴内容直到 PasteEnd;换行不触发执行
                        ed.snapshot();
                        loop {
                            let b = match read_byte(None) {
                                Some(b) => b,
                                None => break,
                            };
                            if b == 0x1b {
                                if let Some(EscEvent::PasteEnd) = read_esc_event() {
                                    break;
                                }
                                continue;
                            }
                            if b == b'\r' { continue; }
                            if b == b'\n' {
                                if !ed.insert(b' ') { break; }
                                continue;
                            }
                            if !ed.insert(b) { break; }
                        }
                        ed.snapshot_break();
                        ed.redraw_line(prompt);
                        continue;
                    }
                    Some(EscEvent::PasteEnd) => continue,
                    Some(EscEvent::Csi(CsiKey::Up)) => ed.history_prev(prompt),
                    Some(EscEvent::Csi(CsiKey::Down)) => ed.history_next(prompt),
                    Some(EscEvent::Csi(CsiKey::Right)) => {
                        if ed.cursor_right() {
                            io::puts(b"\x1b[C");
                        }
                    }
                    Some(EscEvent::Csi(CsiKey::Left)) => {
                        if ed.cursor_left() {
                            io::puts(b"\x08");
                        }
                    }
                    Some(EscEvent::Csi(CsiKey::Home)) => {
                        let n = ed.go_home();
                        if n > 0 {
                            let mut mv = [0u8; 12];
                            let m = utils::fmt_esc_n(n, b'D', &mut mv);
                            io::puts(&mv[..m]);
                        }
                    }
                    Some(EscEvent::Csi(CsiKey::End)) => {
                        let n = ed.go_end();
                        if n > 0 {
                            let mut mv = [0u8; 12];
                            let m = utils::fmt_esc_n(n, b'C', &mut mv);
                            io::puts(&mv[..m]);
                        }
                    }
                    Some(EscEvent::Csi(CsiKey::Delete)) => {
                        if ed.cursor < ed.len {
                            ed.delete_at_cursor();
                            ed.redraw_line(prompt);
                        }
                    }
                    Some(EscEvent::Csi(CsiKey::PgUp)) => ed.history_page(prompt, false),
                    Some(EscEvent::Csi(CsiKey::PgDn)) => ed.history_page(prompt, true),
                    Some(EscEvent::Alt(b)) => match b {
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
                ed.snapshot();
                // 光标在末尾(最常见):增量回显单字符并实时着色,不做全量重绘,
                // 既消除"整行重新打一遍",又保留逐字符实时高亮。
                let at_end = ed.cursor == ed.len;
                if at_end {
                    // 先插入再回显：达到 MAX_LEN 时 insert 返回 false，绝不能
                    // 让屏幕显示出缓冲里并不存在的字符。
                    if ed.insert(c) {
                        let col = crate::highlight::tail_color(&ed.buf[..ed.len - 1], c);
                        io::puts(col);
                        io::puts(&[c]);
                    }
                } else {
                    // 中间插入:必须重绘才能正确反映光标后的内容。
                    if ed.insert(c) {
                        ed.redraw_line(prompt);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(ed.len)
}

/// Ctrl+R 反向历史搜索:实时子串匹配,回车接受、Ctrl-G/C 取消、退格删 query。
fn reverse_search(ed: &mut LineEditor, _prompt: &[u8]) {
    let mut q: Vec<u8> = Vec::new();
    loop {
        let count = history::hist_count();
        let mut found: Option<Vec<u8>> = None;
        for i in (0..count).rev() {
            let mut tmp = [0u8; MAX_LEN];
            let n = history::hist_get(i, &mut tmp);
            if slice_contains(&tmp[..n], &q) {
                found = Some(tmp[..n].to_vec());
                break;
            }
        }
        let mut line = b"\r\x1b[K(reverse-i-search)`".to_vec();
        line.extend_from_slice(&q);
        line.extend_from_slice(b"': ");
        if let Some(h) = &found {
            line.extend_from_slice(h);
        }
        io::puts(&line);

        let c = match read_byte(None) {
            Some(b) => b,
            None => return,
        };
        match c {
            b'\r' | b'\n' => {
                if let Some(h) = found {
                    let n = h.len().min(MAX_LEN);
                    ed.buf[..n].copy_from_slice(&h[..n]);
                    ed.len = n;
                    ed.cursor = n;
                }
                io::puts(b"\r\n");
                return;
            }
            0x07 | 0x03 => {
                io::puts(b"\r\n");
                return;
            }
            0x7f | 8 => {
                q.pop();
            }
            c if (0x20..=0x7e).contains(&c) => q.push(c),
            _ => {}
        }
    }
}

fn slice_contains(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}
