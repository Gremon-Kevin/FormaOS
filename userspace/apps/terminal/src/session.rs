// term/src/session.rs — 一个标签页 = 一个 pty + 一个 shell 子进程 + 一份 VT 网格。
//
// 为什么不用 console/tty 服务：那两个是**串口控制台**的路径（全局唯一 pty 槽 0）。
// 图形终端自己分配 pty（槽 ≥1），自己实现用户态行规程（libtty 是唯一实现源），
// 自己把字节喂给 VT。这与 tty 服务同构，只是输出目的地从串口换成 wire surface。
//
// 数据流：
//   pty master ←write─ 键盘（经 libtty 行规程 / raw 直通）
//   pty master ─read→ VT 解析 → 网格 → 合成
//   VT 回传（DSR/DA）→ 写回 master

use crate::vt::Vt;
use libsystem::api;
use libtty::{LineEvent, EchoOp, LineState};

/// 串口日志。terminal 的 stdout 是 desktop 的会话管道，println! 到不了串口，
/// 排障/验收打印必须走内核控制台。
pub fn serial(msg: &str) {
    let mut v = Vec::with_capacity(msg.len() + 1);
    v.extend_from_slice(msg.as_bytes());
    v.push(b'\n');
    unsafe { api::console_write_kernel(v.as_ptr(), v.len()) };
}

pub const TIOCSPTLCK: u64 = 0x4004_5431;
pub const TCGETS: u64 = 0x5401;
pub const TIOCSWINSZ: u64 = 0x5414;
pub const TIOCSCTTY: u64 = 0x540E;

const O_RDWR: i32 = 2;
const TERMIOS_LFLAG_OFF: usize = 12;
const TERMIOS_OFLAG_OFF: usize = 4;
const TERMIOS_CC_OFF: usize = 17;
const TERMIOS_CC_LEN: usize = 19;

/// 内核 termios 的原始字节（60B）。只读需要的三个字段，避免复制结构体布局。
fn read_termios(fd: i32) -> Option<[u8; 60]> {
    let mut raw = [0u8; 60];
    let rc = unsafe { libc::ioctl(fd, TCGETS as libc::c_ulong, raw.as_mut_ptr()) };
    if rc < 0 {
        None
    } else {
        Some(raw)
    }
}

pub struct Session {
    pub pid: i32,
    pub master: i32,
    pub pts: String,
    pub vt: Vt,
    pub line: LineState,
    pub title: String,
    pub alive: bool,
    /// 串口镜像已写出的字节数（测试用；也便于崩了之后复盘）。
    pub mirrored: usize,
    pub dirty: bool,
}

impl Session {
    pub fn spawn(cols: usize, rows: usize, label: &str) -> Option<Session> {
        let mut path = [0u8; 64];
        let mut fd = unsafe {
            api::pty_alloc(
                path.as_mut_ptr() as *mut libc::c_char,
                path.len(),
                0,
            )
        };
        // 槽位分配失败时重试（旧会话退出回收有延迟）。
        for _ in 0..50 {
            if fd >= 0 {
                break;
            }
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 };
            unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
            fd = unsafe { api::pty_alloc(path.as_mut_ptr() as *mut libc::c_char, path.len(), 0) };
        }
        if fd < 0 {
            serial(&format!("[terminal] pty alloc failed err={fd}"));
            return None;
        }
        let n = path.iter().position(|&b| b == 0).unwrap_or(path.len());
        let pts = String::from_utf8_lossy(&path[..n]).to_string();

        // master 置非阻塞：内核 pty 的空读会睡死在 syscall 里（poll 不可靠），
        // 只有 O_NONBLOCK 能让"排空输出"变成可轮询的动作（同 tty 服务的做法）。
        let nb = unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
        serial(&format!("[terminal] nonblock rc={nb} fd={fd}"));
        // 解锁 slave（内核默认 TIOCSPTLCK 上锁）。
        let mut lock: i32 = 0;
        unsafe { libc::ioctl(fd, TIOCSPTLCK as libc::c_ulong, &mut lock as *mut i32) };
        // 初始 winsize：rows, cols, xpixel, ypixel。
        set_winsize(fd, cols, rows);

        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // 子进程：关掉 master，打开 slave 并 dup 到 0/1/2，然后 exec shell。
            unsafe { libc::close(fd) };
            let cpath = match std::ffi::CString::new(pts.clone()) {
                Ok(v) => v,
                Err(_) => unsafe { libc::_exit(127) },
            };
            let sfd = unsafe { libc::open(cpath.as_ptr(), O_RDWR) };
            if sfd < 0 {
                crate::session::serial(&format!("[terminal] child open {pts} failed err={sfd}"));
                unsafe { libc::_exit(127) };
            }
            for target in 0..3 {
                unsafe { libc::dup2(sfd, target) };
            }
            if sfd > 2 {
                unsafe { libc::close(sfd) };
            }
            let sr = unsafe { libc::setsid() };
            let cr = unsafe { libc::ioctl(0, TIOCSCTTY as libc::c_ulong, 0) };
            serial(&format!(
                "[terminal] child setsid={} ctty={} tty={}",
                sr,
                cr,
                unsafe { libc::isatty(0) }
            ));
            // 终端的 shell 与**控制台登录的 shell** 只应差一件事：它跑在 pty 里。
            // 账号（uid/home/shell 路径）与环境变量都不许在这里另抄一份 ——
            // 统一交给 libconfig::apply_login_env（login 用的也是它，同一份
            // 实现、同一份 PATH 来源）。自己硬编码 PATH 的后果已经实测：
            // 终端里 `echo` 是 "command not found"，控制台里却正常。
            let user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
            // 兜底口径与界面用的那份完全一致（account_or_default）。
            let acct = libconfig::account_or_default(&user);
            let applied = libconfig::apply_login_env(&user, &acct);
            // 上次登录由**这一层**负责，和 login 之于控制台完全对称：
            // 此刻 setsid / TIOCSCTTY / 登录环境都已做完，本进程扮演的就是
            // pty 的 "login"。写一条 wtmp 记录，再把 "Last login: … on ptsN"
            // 直接写进从端（fd 1）——终端模拟器只负责显示字节流，不参与。
            {
                // tty 名按 Linux 的说法给：`/dev/pts/1` → `pts1`（不补零；
                // 终端标签上也用同一个名字，两处必须一致）。
                let base = pts.rsplit('/').next().unwrap_or("");
                let dev = if pts.starts_with("/dev/pts/") {
                    format!("pts{base}")
                } else {
                    base.to_string()
                };
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                if let Some(line) = libconfig::wtmp_last_login(&user, &dev, now) {
                    serial(&format!("[terminal] {line}"));
                    // 与 login 的写法一致：先说本次落在哪个 tty，再说上一次在哪。
                    let out = format!("Login on {dev}\r\n{line}\r\n");
                    serial(&format!("[terminal] wrote tty banner: Login on {dev} / {line}"));
                    unsafe {
                        libc::write(1, out.as_ptr() as *const libc::c_void, out.len())
                    };
                } else {
                    let out = format!("Login on {dev}\r\n");
                    serial(&format!("[terminal] wrote tty banner: Login on {dev} (first login)"));
                    unsafe {
                        libc::write(1, out.as_ptr() as *const libc::c_void, out.len())
                    };
                }
            }
            let home_c = std::ffi::CString::new(acct.home.clone()).unwrap();
            // shell 路径必须是 CString：`String::as_ptr()` 没有 NUL 结尾，
            // execve 会读到堆上后续字节当路径尾巴 → 永远 ENOENT(errno=2)。
            let shell_c = std::ffi::CString::new(acct.shell.clone()).unwrap();
            unsafe {
                libc::chdir(home_c.as_ptr());
            }
            let argv: [*const libc::c_char; 2] =
                [shell_c.as_ptr(), core::ptr::null()];
            serial(&format!(
                "[terminal] child env applied={applied} user={user} shell={}",
                acct.shell
            ));
            let rc = unsafe { libc::execve(shell_c.as_ptr(), argv.as_ptr(), core::ptr::null()) };
            let e = unsafe { *libc::__errno_location() };
            serial(&format!(
                "[terminal] child exec failed rc={} errno={} tty={}",
                rc,
                e,
                unsafe { libc::isatty(0) }
            ));
            unsafe { libc::_exit(127) };
        }
        if pid < 0 {
            serial(&format!("[terminal] fork failed err={pid}"));
            unsafe { libc::close(fd) };
            return None;
        }

        serial(&format!("[terminal] pty slot path={} master={} pid={}", pts, fd, pid));
        serial(&format!("[terminal] spawn ok pid={pid}"));
        Some(Session {
            pid,
            master: fd,
            pts,
            vt: Vt::new(cols, rows),
            line: LineState::new(),
            title: label.to_string(),
            alive: true,
            mirrored: 0,
            dirty: true,
        })
    }

    fn sync_line(&mut self) {
        if let Some(raw) = read_termios(self.master) {
            let lflag = u32::from_le_bytes(raw[TERMIOS_LFLAG_OFF..TERMIOS_LFLAG_OFF + 4].try_into().unwrap());
            let cc = &raw[TERMIOS_CC_OFF..TERMIOS_CC_OFF + TERMIOS_CC_LEN];
            self.line.apply_termios(lflag, cc);
        }
    }

    fn write_master(&mut self, bytes: &[u8]) {
        let mut off = 0;
        let mut guard = 0;
        while off < bytes.len() && guard < 64 {
            let n = unsafe {
                libc::write(
                    self.master,
                    bytes[off..].as_ptr() as *const libc::c_void,
                    bytes.len() - off,
                )
            };
            if n <= 0 {
                {
                    static NW: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    if NW.load(core::sync::atomic::Ordering::Relaxed) < 8 {
                        NW.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                        let e = unsafe { *libc::__errno_location() };
                        serial(&format!("[terminal] write rc={} errno={}", n, e));
                    }
                }
                break;
            }
            off += n as usize;
            guard += 1;
        }
    }

    /// 键盘输入的一个字节 → 行规程 → 回显到网格 / 写入 master。
    pub fn input_byte(&mut self, b: u8) {
        self.sync_line();
        match libtty::tty_line_edit(b, &mut self.line) {
            LineEvent::Echo(op) => match op {
                EchoOp::Char(c) => self.vt.feed(&[c]),
                EchoOp::Backspace => {
                    self.vt.feed(b"\x08");
                    // 终端回显 "BS SP BS"：先擦掉字模，避免 VT 里只退一格不擦。
                    self.vt.feed(b" \x08");
                }
                EchoOp::Newline => self.vt.feed(b"\r\n"),
            },
            LineEvent::Line => {
                let line = self.line.buf[..self.line.len].to_vec();
                self.line.clear();
                self.write_master(&line);
                self.write_master(b"\r");
                self.vt.feed(b"\r\n");
            }
            LineEvent::Signal(ch) => {
                // 无作业控制：把信号字符当普通字节送给前台（shell 自己解释），
                // 失败也不串行化整条链路。
                self.write_master(&[ch]);
                self.vt.feed(b"^C");
            }
            LineEvent::Ignore => {}
            LineEvent::RawByte(b) => self.write_master(&[b]),
        }
        self.dirty = true;
    }

    /// 子进程输出：读 master → ONLCR → VT。返回本轮是否有变化。
    ///
    /// master 在 spawn 时已置 O_NONBLOCK，所以这里可以直接读到 EAGAIN 为止；
    /// 不要用 poll 探测（pty 的 poll 语义在 port 层不可靠，且空读会睡死）。
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        let mut guard = 0;
        let mut probes = 0u32;
        loop {
            let mut buf = [0u8; 4096];
            let n = unsafe {
                libc::read(
                    self.master,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            {
                static NP: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if NP.load(core::sync::atomic::Ordering::Relaxed) < 2 {
                    NP.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    serial(&format!("[terminal] pump fd={} n={}", self.master, n));
                }
            }
            if n < 0 {
                break;
            }
            if n == 0 {
                if self.alive {
                    serial("[terminal] eof on master");
                }
                self.alive = false;
                break;
            }
            let got = &buf[..n as usize];
            // ONLCR：内核 pty 只存 oflag，不替我们插 \r；这里按 termios 决定。
            let onlcr = read_termios(self.master)
                .map(|raw| {
                    let oflag = u32::from_le_bytes(
                        raw[TERMIOS_OFLAG_OFF..TERMIOS_OFLAG_OFF + 4].try_into().unwrap(),
                    );
                    oflag & 0x0004 != 0
                })
                .unwrap_or(true);
            if onlcr && got.contains(&b'\n') {
                let mut out = Vec::with_capacity(got.len() + 8);
                let mut prev = 0u8;
                for &b in got {
                    if b == b'\n' && prev != b'\r' {
                        out.push(b'\r');
                    }
                    out.push(b);
                    prev = b;
                }
                self.vt.feed(&out);
            } else {
                self.vt.feed(got);
            }
            // 串口镜像：测试靠它断言 shell 输出，也方便现场复盘。
            if self.mirrored == 0 {
                serial(&format!("[terminal] first output n={}", n));
            }
            if self.mirrored < 262144 {
                unsafe { api::console_write_kernel(got.as_ptr(), got.len()) };
                self.mirrored += got.len();
            }
            changed = true;
            guard += 1;
            if guard >= 256 {
                break;
            }
        }
        if !self.vt.reply.is_empty() {
            let reply = core::mem::take(&mut self.vt.reply);
            self.write_master(&reply);
            changed = true;
        }
        if self.vt.dirty {
            changed = true;
            self.vt.dirty = false;
        }
        if changed {
            self.dirty = true;
        }
        changed
    }

    /// 窗口内容尺寸变化 → winsize + 网格。
    pub fn resize(&mut self, cols: usize, rows: usize) {
        set_winsize(self.master, cols, rows);
        self.vt.resize(cols, rows);
        self.dirty = true;
    }

    /// 关闭：杀子进程 + 关 master（slave EOF 后 shell 会自己退出）。
    pub fn close(&mut self) {
        if self.alive {
            unsafe { libc::kill(self.pid, 9) };
        }
        let _ = unsafe { libc::waitpid(self.pid, core::ptr::null_mut(), 1) };
        unsafe { libc::close(self.master) };
        self.alive = false;
    }

    /// 非阻塞回收僵尸（不阻塞界面）。
    pub fn reap(&mut self) {
        if !self.alive {
            let _ = unsafe { libc::waitpid(self.pid, core::ptr::null_mut(), 1) };
        }
    }
}

fn set_winsize(fd: i32, cols: usize, rows: usize) {
    let mut ws = [0u16; 4];
    ws[0] = rows as u16;
    ws[1] = cols as u16;
    ws[2] = 0;
    ws[3] = 0;
    unsafe { libc::ioctl(fd, TIOCSWINSZ as libc::c_ulong, ws.as_ptr()) };
}
