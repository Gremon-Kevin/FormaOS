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

/// 光标闪烁:读键循环每 2ms 空转一次,正好当定时器用(500ms 相位)。
/// 只切 DECTCEM(?25h/?25l),形状仍由 DECSCUSR 决定。
static mut BLINK_AT: u64 = 0;
static mut BLINK_ON: bool = true;

fn blink_tick() {
    let now = now_ms();
    if now.saturating_sub(unsafe { BLINK_AT }) < 500 {
        return;
    }
    unsafe { BLINK_AT = now };
    let on = unsafe { !BLINK_ON };
    unsafe { BLINK_ON = on };
    io::puts(if on { b"\x1b[?25h" } else { b"\x1b[?25l" });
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
        // 信号 trap:用 0xFF 作为"检查点"哨兵,由调用方执行动作。
        if crate::traps::has_pending() {
            return Some(0xFF);
        }
        blink_tick();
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

    /// 删除光标处字符(Del 键),按 UTF-8 字符边界整字删除。
    pub fn delete_at_cursor(&mut self) {
        if self.cursor >= self.len {
            return;
        }
        let end = crate::utils::next_char(&self.buf, self.len, self.cursor);
        self.buf.copy_within(end..self.len, self.cursor);
        self.len -= end - self.cursor;
    }

    /// 退格:按 UTF-8 字符边界整字删除。
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = crate::utils::prev_char(&self.buf, self.cursor);
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, start);
        }
        self.len -= self.cursor - start;
        self.cursor = start;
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

    /// 光标左移一个 UTF-8 字符,返回移动的显示列数。
    pub fn cursor_left(&mut self) -> usize {
        if self.cursor == 0 {
            return 0;
        }
        let start = crate::utils::prev_char(&self.buf, self.cursor);
        let w = crate::utils::display_width(&self.buf[start..self.cursor]);
        self.cursor = start;
        w
    }

    /// 光标右移一个 UTF-8 字符,返回移动的显示列数。
    pub fn cursor_right(&mut self) -> usize {
        if self.cursor >= self.len {
            return 0;
        }
        let end = crate::utils::next_char(&self.buf, self.len, self.cursor);
        let w = crate::utils::display_width(&self.buf[self.cursor..end]);
        self.cursor = end;
        w
    }

    /// 回行首,返回需要左移的显示列数。
    pub fn go_home(&mut self) -> usize {
        let w = crate::utils::display_width(&self.buf[..self.cursor]);
        self.cursor = 0;
        w
    }

    /// 到行尾,返回需要右移的显示列数。
    pub fn go_end(&mut self) -> usize {
        let w = crate::utils::display_width(&self.buf[self.cursor..self.len]);
        self.cursor = self.len;
        w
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
        let total = utils::display_width(&self.buf[..self.len]);
        let cur = utils::display_width(&self.buf[..self.cursor]);
        if total > cur {
            let mut mv = [0u8; 12];
            let n = utils::fmt_esc_n(total - cur, b'D', &mut mv);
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
    /// Shift+Up/Down:控制台回滚一行。
    ViewUp,
    ViewDown,
    /// Shift+PgUp/PgDn:控制台回滚一页。
    ViewPageUp,
    ViewPageDown,
    /// CSI 200~ 括号粘贴开始。
    PasteStart,
    /// CSI 201~ 括号粘贴结束(内容由 PasteStart 分支整段消费,正常不会单独到达)。
    PasteEnd,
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
    if kind == 0xFF {
        crate::traps::dispatch_pending();
        return None;
    }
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
        if b == 0xFF {
            crate::traps::dispatch_pending();
            return None;
        }
        if (0x40..=0x7E).contains(&b) {
            // 终止字节
            let shift = nparams >= 1 && matches!(params[1], 2 | 4 | 6);
            return match b {
                b'A' => Some(if shift { CsiKey::ViewUp } else { CsiKey::Up }),
                b'B' => Some(if shift { CsiKey::ViewDown } else { CsiKey::Down }),
                b'C' => Some(CsiKey::Right),
                b'D' => Some(CsiKey::Left),
                b'H' => Some(CsiKey::Home),
                b'F' => Some(CsiKey::End),
                b'~' => match params.first().copied().unwrap_or(0) {
                    1 | 7 => Some(CsiKey::Home),
                    3 => Some(CsiKey::Delete),
                    4 | 8 => Some(CsiKey::End),
                    5 => Some(if shift { CsiKey::ViewPageUp } else { CsiKey::PgUp }),
                    6 => Some(if shift { CsiKey::ViewPageDown } else { CsiKey::PgDn }),
                    200 => Some(CsiKey::PasteStart),
                    201 => Some(CsiKey::PasteEnd),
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

/// 括号粘贴(终端在剪贴板内容两侧包 CSI 200~ / CSI 201~)。
/// 内容按字面插入:不执行、不解释控制键。行编辑器是单行的,粘贴里
/// 的换行/制表符一律转成空格(避免半条命令被执行)。
fn paste_into(ed: &mut LineEditor, prompt: &[u8]) {
    // 历史浏览态下粘贴视为开始编辑:先离开历史视图,避免改到历史缓冲。
    ed.exit_history();
    // 0=普通 1=ESC 2=ESC[ 3=参数累积
    let mut state = 0u8;
    let mut num = 0u32;
    loop {
        // 每个字节给 2s 窗口:终端只发开始标记时会正常退出,不挂死。
        let Some(c) = read_byte(Some(now_ms() + 2000)) else {
            break;
        };
        if c == 0xFF {
            crate::traps::dispatch_pending();
            continue;
        }
        match state {
            0 => {
                if c == 0x1b {
                    state = 1;
                } else if c == b'\r' {
                    // CRLF 的 CR 丢弃
                } else if c == b'\n' || c == b'\t' {
                    if ed.len < MAX_LEN {
                        ed.insert(b' ');
                        io::puts(b" ");
                    }
                } else if c >= 0x20 {
                    if ed.len < MAX_LEN {
                        ed.insert(c);
                        io::puts(&[c]);
                    }
                }
            }
            1 => {
                state = if c == b'[' { 2 } else { 0 };
            }
            2 => {
                if c.is_ascii_digit() {
                    num = (c - b'0') as u32;
                    state = 3;
                } else {
                    state = 0;
                }
            }
            _ => {
                if c.is_ascii_digit() {
                    num = num.saturating_mul(10).saturating_add((c - b'0') as u32);
                } else if c == b'~' {
                    if num == 201 {
                        break;
                    }
                    num = 0;
                    state = 0;
                } else {
                    num = 0;
                    state = 0;
                }
            }
        }
    }
    ed.redraw_line(prompt);
}

/// 行读取。返回 Ok(len) 正常;Err(()) EOF(pty 关闭)。
enum SearchOutcome {
    Accept,
    Cancel,
}

/// Ctrl-R 反向历史搜索。query 从空开始;Ctrl-R 继续向更早匹配,
/// Enter 接受并返回主循环执行,Esc/Ctrl-G 取消恢复原行。
fn reverse_search(ed: &mut LineEditor, prompt: &[u8]) -> Result<SearchOutcome, ()> {
    let mut query = [0u8; 64];
    let mut qlen = 0usize;
    let mut saved = [0u8; MAX_LEN];
    let saved_len = ed.len;
    saved[..saved_len].copy_from_slice(&ed.buf[..saved_len]);
    let mut start = 0usize;
    let mut found = history::hist_search(&query[..qlen], start);
    loop {
        show_search(&query[..qlen], found);
        let Some(c) = read_byte(None) else {
            return Err(());
        };
        match c {
            0x12 => {
                // 继续向更早的匹配
                if let Some(idx) = found {
                    start = if idx == 0 { 0 } else { idx - 1 };
                    found = history::hist_search(&query[..qlen], start);
                }
            }
            0x07 | 0x03 | 0x1b => {
                ed.len = saved_len;
                ed.cursor = saved_len;
                ed.buf[..saved_len].copy_from_slice(&saved[..saved_len]);
                ed.redraw_line(prompt);
                return Ok(SearchOutcome::Cancel);
            }
            b'\n' | b'\r' => {
                if let Some(idx) = found {
                    ed.len = history::hist_get(idx, &mut ed.buf);
                    ed.cursor = ed.len;
                    ed.redraw_line(prompt);
                    return Ok(SearchOutcome::Accept);
                }
                ed.len = saved_len;
                ed.cursor = saved_len;
                ed.buf[..saved_len].copy_from_slice(&saved[..saved_len]);
                ed.redraw_line(prompt);
                return Ok(SearchOutcome::Cancel);
            }
            8 | 127 => {
                if qlen == 0 {
                    ed.len = saved_len;
                    ed.cursor = saved_len;
                    ed.buf[..saved_len].copy_from_slice(&saved[..saved_len]);
                    ed.redraw_line(prompt);
                    return Ok(SearchOutcome::Cancel);
                }
                qlen = utils::prev_char(&query[..qlen], qlen);
                start = 0;
                found = history::hist_search(&query[..qlen], start);
            }
            0x15 => {
                qlen = 0;
                start = 0;
                found = history::hist_search(&query[..qlen], start);
            }
            c if c >= 0x20 => {
                if qlen < query.len() {
                    query[qlen] = c;
                    qlen += 1;
                }
                start = 0;
                found = history::hist_search(&query[..qlen], start);
            }
            _ => {}
        }
    }
}

fn show_search(query: &[u8], found: Option<usize>) {
    io::puts(b"\r\x1b[K");
    io::puts(b"\x1b[38;5;75m(reverse-i-search)\x1b[0m ");
    if query.is_empty() {
        io::puts(b"''");
    } else {
        io::puts(b"'");
        io::puts(query);
        io::puts(b"'");
    }
    io::puts(b": ");
    let Some(idx) = found else {
        if !query.is_empty() {
            io::puts(b"(failed)");
        }
        return;
    };
    let mut buf = [0u8; MAX_LEN];
    let n = history::hist_get(idx, &mut buf);
    let cols = unsafe { libsystem::api::tty_col() };
    let cols = if cols > 0 { cols as usize } else { 80 };
    let prefix = 22 + utils::display_width(query);
    let maxw = cols.saturating_sub(prefix).max(12);
    let start = tail_start(&buf[..n], maxw);
    io::puts(&buf[start..n]);
}

/// 让后缀 [start..] 的显示宽度不超过 maxw,返回起点。
fn tail_start(s: &[u8], maxw: usize) -> usize {
    let mut start = s.len();
    while start > 0 {
        let p = utils::prev_char(s, start);
        if utils::display_width(&s[p..]) > maxw {
            break;
        }
        start = p;
    }
    start
}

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
    // 编辑态:竖向 beam 光标(fbconsole 支持 DECSCUSR;不支持则忽略)。
    io::puts(b"\x1b[5 q");
    // 光标闪烁起点(读键循环里按 500ms 相位切 ?25h/?25l)。
    unsafe {
        BLINK_AT = now_ms();
        BLINK_ON = true;
    }
    io::puts(b"\x1b[?25h");
    // 开括号粘贴:终端在剪贴板内容两侧包 CSI 200~/201~,内容按字面
    // 插入而不触发执行/高亮解析。不支持的终端忽略该私有模式。
    io::puts(b"\x1b[?2004h");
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
                    let start = utils::prev_char(&ed.buf, ed.cursor);
                    let w = utils::display_width(&ed.buf[start..ed.cursor]);
                    ed.backspace();
                    if mid || w != 1 || crate::highlight::enabled() {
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
                if n > 0 {
                    let mut mv = [0u8; 12];
                    let m = utils::fmt_esc_n(n, b'C', &mut mv);
                    io::puts(&mv[..m]);
                }
            }
            0x0b => {
                // Ctrl-K 删到行尾
                let mid = ed.cursor < ed.len;
                ed.kill_to_end();
                if mid || crate::highlight::enabled() {
                    ed.redraw_line(prompt);
                } else {
                    io::puts(b"\x1b[K");
                }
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
                let removed_w = utils::display_width(&ed.buf[ed.cursor..old_cur]);
                if removed_w > 0 {
                    if ed.cursor < ed.len || crate::highlight::enabled() {
                        ed.redraw_line(prompt);
                    } else {
                        for _ in 0..removed_w {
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
            0x12 => {
                // Ctrl-R 反向历史搜索
                match reverse_search(ed, prompt)? {
                    SearchOutcome::Accept => {
                        io::puts(b"\r\n");
                        break;
                    }
                    SearchOutcome::Cancel => {}
                }
            }
            0x1b => {
                // ESC：统一解析 CSI/SS3 序列或 Alt+普通字节（逐字节+截止窗口）
                match read_esc() {
                    Some(EscKey::Csi(CsiKey::Up)) => ed.history_prev(prompt),
                    Some(EscKey::Csi(CsiKey::Down)) => ed.history_next(prompt),
                    Some(EscKey::Csi(CsiKey::Right)) => {
                        let n = ed.cursor_right();
                        if n > 0 {
                            let mut mv = [0u8; 12];
                            let m = utils::fmt_esc_n(n, b'C', &mut mv);
                            io::puts(&mv[..m]);
                        }
                    }
                    Some(EscKey::Csi(CsiKey::Left)) => {
                        let n = ed.cursor_left();
                        if n > 0 {
                            let mut mv = [0u8; 12];
                            let m = utils::fmt_esc_n(n, b'D', &mut mv);
                            io::puts(&mv[..m]);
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
                        if n > 0 {
                            let mut mv = [0u8; 12];
                            let m = utils::fmt_esc_n(n, b'C', &mut mv);
                            io::puts(&mv[..m]);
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
                    // 控制台回滚:shell 只负责把请求发给 tty 的 fbconsole
                    // (OSC 51);下一次按键/输出会把视图拉回实时。
                    Some(EscKey::Csi(CsiKey::ViewUp)) => {
                        io::puts(b"\x1b]51;lineup=1\x07");
                    }
                    Some(EscKey::Csi(CsiKey::ViewDown)) => {
                        io::puts(b"\x1b]51;linedown=1\x07");
                    }
                    Some(EscKey::Csi(CsiKey::ViewPageUp)) => {
                        io::puts(b"\x1b]51;up=1\x07");
                    }
                    Some(EscKey::Csi(CsiKey::ViewPageDown)) => {
                        io::puts(b"\x1b]51;down=1\x07");
                    }
                    // 括号粘贴:整段内容按字面插入,不触发 Enter/Ctrl 语义。
                    Some(EscKey::Csi(CsiKey::PasteStart)) => paste_into(ed, prompt),
                    Some(EscKey::Csi(CsiKey::PasteEnd)) => {}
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
                if mid || crate::highlight::enabled() {
                    // 实时高亮开启:输入即整行重绘;关闭时走裸回显快路径。
                    ed.redraw_line(prompt);
                } else {
                    io::puts(&[c]);
                }
            }
            // 多字节 UTF-8（§6.27）：德语布局的 ü/ö/ä/ß/§ 都是两字节。
            // 以前这里把 0x20..=0x7E 之外的一切丢掉，所以"布局切过去了、
            // 键也解出来了"却一个字都打不进命令行——字节到了 sh 门口被扔了。
            // 必须整段收下再插入：按单字节插会把 UTF-8 切断在光标中间，
            // 之后的删除/高亮都按"字节不是字符"算，整行就坏了。
            c if c >= 0x80 => {
                let need = if c & 0xE0 == 0xC0 {
                    2
                } else if c & 0xF0 == 0xE0 {
                    3
                } else if c & 0xF8 == 0xF0 {
                    4
                } else {
                    1
                };
                let mut seq = [c, 0, 0, 0];
                let mut n = 1usize;
                let mut ok = need > 1;
                while n < need {
                    match read_byte(Some(now_ms() + 100)) {
                        Some(b) if b & 0xC0 == 0x80 => {
                            seq[n] = b;
                            n += 1;
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok && core::str::from_utf8(&seq[..n]).is_ok() {
                    ed.exit_history();
                    let mid = ed.cursor < ed.len;
                    for &b in &seq[..n] {
                        ed.insert(b);
                    }
                    if mid || crate::highlight::enabled() {
                        ed.redraw_line(prompt);
                    } else {
                        io::puts(&seq[..n]);
                    }
                }
            }
            // 信号 trap 检查点(见 read_byte 的 0xFF 哨兵)。
            0xFF => {
                if crate::traps::dispatch_pending() {
                    io::puts(b"\r\n");
                    ed.redraw_line(prompt);
                }
            }
            _ => {}
        }
    }
    Ok(ed.len)
}
