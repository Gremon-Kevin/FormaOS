// kernel/src/ipc/pty.rs??? Port ???? PTY master/slave ??
//
// 标准语义：pty = 一对 Port stream（master/slave 互为收发）。
//   slave_rx: master 写、slave 读；master_rx: slave 写、master 读。
// refs 与 CapObject::PtyMaster / CapObject::PtySlave 的引用计数管理：
//   master fd addref → slave_rx.send++ 与 master_rx.recv++
//   slave fd addref → slave_rx.recv++ 与 master_rx.send++
//   释放时机：master_refs==0 && slave_refs==0 时回收 port 与 refs。
// EOF / EPIPE：port_stream 关闭侧写 0 字节 = 对侧 EOF。
//   slave 关闭写侧 → master 读到 EOF；master 关闭写侧 → slave 读到 EOF。

use crate::ipc_port;
use crate::sync::SpinLock;
use crate::syscall::EAGAIN;

pub const PTY_INIT_CAP: usize = 16;
/// pty 分配：创建一对 port stream，建立 master/slave 收发环。

// ---------------------------------------------------------------------------
// termios：行编辑、回显、控制字符处理由 libtty 完成；内核只存原始 termios。

pub const NCCS: usize = 32;
pub const VINTR: usize = 0; // ^C
pub const VQUIT: usize = 1; // ^\
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4; // ^D
pub const VTIME: usize = 5;
pub const VMIN: usize = 6;
pub const VSUSP: usize = 10; // ^Z

pub const ISIG: u32 = 0x0001;
pub const ICANON: u32 = 0x0002;
pub const ECHO: u32 = 0x0008;
pub const ECHOE: u32 = 0x0010;
pub const ECHOK: u32 = 0x0020;
pub const ECHONL: u32 = 0x0040;
pub const NOFLSH: u32 = 0x0080;
pub const TOSTOP: u32 = 0x0100;
pub const ECHOCTL: u32 = 0x0200;
pub const IEXTEN: u32 = 0x8000;
pub const OPOST: u32 = 0x0001;
pub const ONLCR: u32 = 0x0004;
pub const OCRNL: u32 = 0x0008;
pub const ONOCR: u32 = 0x0010;
pub const ONLRET: u32 = 0x0020;
pub const ICRNL: u32 = 0x0100;
pub const IXON: u32 = 0x0400;
pub const IUTF8: u32 = 0x4000;
pub const CS8: u32 = 0x0300;
pub const CREAD: u32 = 0x0080;
pub const CLOCAL: u32 = 0x0800;

const IFLAG_OK: u32 = ICRNL | IXON | IUTF8;
/// 解析 cflag：波特率/数据位/停止位/校验，存入 termios。
const OFLAG_OK: u32 = OPOST | ONLCR | OCRNL | ONOCR | ONLRET;
const CFLAG_OK: u32 = CS8 | CREAD | CLOCAL;
const LFLAG_OK: u32 = ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHONL | NOFLSH | TOSTOP
    | ECHOCTL | IEXTEN;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Termios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; NCCS],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

impl Termios {
    pub const fn default_console() -> Self {
    /// canonical + 行缓冲：按 \n 切行；非 canonical 按 min/time。
        Termios {
            c_iflag: 0,
            c_oflag: OPOST | ONLCR,
            c_cflag: 0,
            c_lflag: ISIG | ICANON | ECHO,
            c_line: 0,
            c_cc: [
                0x03, 0x1c, 0x7f, 0x15, 0x04, 0, 1, 0, 0x11, 0x13, 0x1a, 0, 0x12, 0x0f, 0x17, 0x16,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            c_ispeed: 0,
            c_ospeed: 0,
        }
    }

    /// 过滤非法 flag（未知位清零）；控制字符值接受任意字节。
    pub fn sanitize(&mut self) {
        self.c_iflag &= IFLAG_OK;
        self.c_oflag &= OFLAG_OK;
        self.c_cflag &= CFLAG_OK;
        self.c_lflag &= LFLAG_OK;
    }
}

pub type Winsize = [u16; 4];
/// winsize：TIOCGWINSZ/TIOCSWINSZ，rows/cols/xpixel/ypixel。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PtyError {
    BadIndex,
    WouldBlock,
    BrokenPipe,
    Locked,
    // slave open 时按 POSIX TIOCSPTLCK 检查 locked 状态。
}

fn read_error(errno: i32) -> PtyError {
    match errno {
        EAGAIN => PtyError::WouldBlock,
        _ => PtyError::BadIndex,
    }
}
fn write_error(errno: i32) -> PtyError {
    match errno {
        EAGAIN => PtyError::WouldBlock,
        crate::syscall::EPIPE => PtyError::BrokenPipe,
        _ => PtyError::BadIndex,
    }
}

#[derive(Clone, Copy)]
pub struct PtyEntry {
    pub used: bool,
    pub slave_rx: u32,   // port id: master 写 → slave 读
    pub master_rx: u32,  // port id: slave 写 → master 读
    pub owner: u32,      // 分配者 pid（P1 槽位 0 防双 tty）
    pub locked: bool,    // TIOCSPTLCK：slave open 需解锁
    pub master_refs: u32,
    pub slave_refs: u32,
    pub gen: u32,        // 槽位世代号（防 ABA）
    pub termios: Termios, // 内核权威状态（TCGETS/TCSETS 直读写）
    pub winsize: Winsize, // TIOCGWINSZ/TIOCSWINSZ
    pub fg_pid: u32,      // 前台 pid：slave 打开者（login→exec sh 后 pid 不变）
}
const EMPTY: PtyEntry = PtyEntry {
    used: false,
    slave_rx: 0,
    master_rx: 0,
    owner: 0,
    locked: false,
    master_refs: 0,
    slave_refs: 0,
    gen: 0,
    termios: Termios::default_console(),
    winsize: [25, 80, 0, 0],
    fg_pid: 0,
};

static PTYS: SpinLock<alloc::vec::Vec<PtyEntry>> = SpinLock::new(alloc::vec::Vec::new());
/// 查 pty 多路复用：按 fd 取对应 port，最多 16 条；返回 0 表示无。

pub fn init() {
}
    // 复用：若 pty_alloc 已建且 fd 匹配，复用之。

fn make_stream() -> Result<u32, &'static str> {
    let id = ipc_port::port_create_with_class(ipc_port::RtClass::Control).ok_or("pty: oom")?;
    if ipc_port::port_setopt(id, ipc_port::PORT_OPT_STREAM).is_err() {
        ipc_port::port_close_recv(id);
        ipc_port::port_close_send(id);
        return Err("pty: stream init failed");
    }
    Ok(id)
}

fn init_slot(e: &mut PtyEntry, idx: usize, owner: u32) -> Result<usize, &'static str> {
/// 释放 pty：按 fd 找 master port + 关闭 slave。
    let slave_rx = make_stream()?;
    let master_rx = match make_stream() {
        Ok(id) => id,
        Err(e) => {
            ipc_port::port_close_recv(slave_rx);
            ipc_port::port_close_send(slave_rx);
            return Err(e);
        }
    };
    ipc_port::port_close_recv(slave_rx);
    ipc_port::port_close_send(master_rx);
    *e = PtyEntry {
        used: true,
        slave_rx,
        master_rx,
        owner,
        locked: true, // 默认锁定，对应 POSIX unlockpt 解锁后才能 open slave。
        master_refs: 1,
        slave_refs: 0,
        gen: e.gen.wrapping_add(1),
        termios: Termios::default_console(),
        winsize: [25, 80, 0, 0],
        fg_pid: 0,
    };
    Ok(idx)
}

/// 分配 console pty：master 给 console 持有者，slave 给 shell。
/// `console` 用于 ptystress / 控制台登录；返回 0 表示失败。
///   master_rx: recv=1（master 收到 slave 的 open）；send=1（slave open 后）
pub fn pty_alloc(owner: u32, console: bool) -> Result<usize, &'static str> {
    let mut g = PTYS.lock();
    // 槽位 0 永久保留给 console pty：非 console 分配也必须从 1 起扫描。
    // 旧实现空表时 g.len()-1 == 0，第一个普通 pty 落进 0，随后
    // pty_alloc(console=true) 永远报 "slot 0 busy" —— 没有登录 shell。
    if g.is_empty() {
        if g.try_reserve(1).is_err() {
            return Err("pty: oom");
        }
        g.push(EMPTY);
    }
    if console {
        if g[0].used {
            return Err("pty: slot 0 busy");
        }
        return init_slot(&mut g[0], 0, owner);
    }
    for i in 1..g.len() {
    // 复用检查：若已有匹配的 pty 则复用。
        if !g[i].used {
            return init_slot(&mut g[i], i, owner);
        }
    }
    if g.try_reserve(1).is_err() {
        return Err("pty: oom");
    }
    g.push(EMPTY);
    let idx = g.len() - 1;
    init_slot(&mut g[idx], idx, owner)
}

pub fn pty_abort(idx: usize) {
/// 关 master fd：按 fd 找 master，减引用。
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            ipc_port::port_close_send(e.slave_rx);
            ipc_port::port_close_recv(e.slave_rx);
            ipc_port::port_close_send(e.master_rx);
            ipc_port::port_close_recv(e.master_rx);
            e.used = false;
        }
    }
}

pub fn pty_master_addref(idx: usize) {
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            e.master_refs += 1;
            ipc_port::port_send_addref(e.slave_rx);
            ipc_port::port_recv_addref(e.master_rx);
        }
    }
}

pub fn pty_slave_addref(idx: usize) {
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            e.slave_refs += 1;
            ipc_port::port_recv_addref(e.slave_rx);
            ipc_port::port_send_addref(e.master_rx);
        }
    }
}

/// 统计当前仍持有该 pty slave/master 的 fd 个数（cap 表是权威）。
///
/// 调用点（`sys_*::close`）在关闭对象之后才清 cap 槽，所以调用 pty_close_*
/// 时本次要关的那个 cap 仍在表里——返回值要减 1 才是"真正剩下的持有者"。
fn caps_count(idx: usize, master: bool) -> u32 {
    let procs = crate::process::table_locked();
    let mut n = 0u32;
    for p in procs.iter() {
        if matches!(p.state, crate::process::ProcState::Free) {
            continue;
        }
        for e in p.caps.iter() {
            let hit = if master {
                matches!(e.object, crate::process::CapObject::PtyMaster(i) if i as usize == idx)
            } else {
                matches!(e.object, crate::process::CapObject::PtySlave(i) if i as usize == idx)
            };
            if hit {
                n += 1;
            }
        }
    }
    n
}

pub fn pty_close_master(idx: usize, still_in_table: bool) {
    // 幽灵 close 防护：引用计数一旦被多减一次就会掉到 0，此时端口被关掉，
    // tty 立刻拿到 POLLHUP，而持有者的 cap 还在——登录会话永久卡死。
    // cap 表是权威：还有其它持有者就把计数拉回去，并**跳过**端口关闭
    // （每个持有者在 open/dup 时都加过一次端口引用，关闭必须一一对应）。
    let holders = if still_in_table { caps_count(idx, true).saturating_sub(1) } else { caps_count(idx, true) };
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if !e.used {
            return;
        }
        if holders > 0 {
            e.master_refs = holders;
            return;
        }
        // 取证（0005 §12.62）：真正关端口的这一支。若某次启动出现"tty 还活着
        // 但 master 被关"，这里就是唯一入口——记下关之前的两侧引用与 cap 数。
        crate::diag::emit(
            crate::diag::Domain::Tty,
            1,
            idx as u64,
            ((e.master_refs as u64) << 32) | e.slave_refs as u64,
            holders as u64,
        );
        e.master_refs = e.master_refs.saturating_sub(1);
        ipc_port::port_close_send(e.slave_rx);
        ipc_port::port_close_recv(e.master_rx);
        if e.master_refs == 0 && e.slave_refs == 0 {
            e.used = false; // port 释放后 refs 清零，标记可复用。
        }
    }
}

pub fn pty_close_slave(idx: usize, still_in_table: bool) {
    let holders = if still_in_table { caps_count(idx, false).saturating_sub(1) } else { caps_count(idx, false) };
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if !e.used {
            return;
        }
        if holders > 0 {
            e.slave_refs = holders;
            return;
        }
        // 取证（0005 §12.62）：真正关端口的这一支（会顺带关掉 master 的
        // recv → tty 立刻看到 EOF/HUP）。同 pty_close_master 的理由。
        crate::diag::emit(
            crate::diag::Domain::Tty,
            2,
            idx as u64,
            ((e.master_refs as u64) << 32) | e.slave_refs as u64,
            holders as u64,
        );
        e.slave_refs = e.slave_refs.saturating_sub(1);
        ipc_port::port_close_recv(e.slave_rx);
        ipc_port::port_close_send(e.master_rx);
        if e.master_refs == 0 && e.slave_refs == 0 {
            e.used = false;
        }
    }
}

pub fn pty_master_refs(idx: usize) -> u32 {
    PTYS.lock().get(idx).map(|e| e.master_refs).unwrap_or(0)
}
pub fn pty_slave_refs(idx: usize) -> u32 {
    PTYS.lock().get(idx).map(|e| e.slave_refs).unwrap_or(0)
}

/// 诊断快照：`(used, locked, master_refs, slave_refs)`。
/// `/dev/pts/N` open 失败时用（0005 §12.62）——区分"槽位没分配 / 还锁着 /
/// 被谁占着"，而不是只看一个 err=-1。
pub fn pty_state(idx: usize) -> (bool, bool, u32, u32) {
    PTYS.lock()
        .get(idx)
        .map(|e| (e.used, e.locked, e.master_refs, e.slave_refs))
        .unwrap_or((false, false, 0, 0))
}

/// 诊断计数：按键经 pty 进/出的字节数，以及写失败次数。
/// 登录卡死时用来判断是「根本没进 pty」还是「进了但没人读」。
pub static PTY_BYTES_IN: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
pub static PTY_BYTES_OUT: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
pub static PTY_WRITE_FAILS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

pub fn pty_read_master(idx: usize, buf: &mut [u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.master_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    let r = ipc_port::port_stream_read(pid, buf).map_err(read_error);
    // 取证（0005 §12.82）：与 Tty 9（slave 写）配对，判断"tty 有没有把
    // 第二个子进程的字节从 master 读走"。这是**每次读**的热路径事件：
    // 只入环、不打印——串口是测试的权威文本源，逐 I/O 打印会把命令行
    // 输出冲出窗口（shfeat 实测）。
    {
        static NR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NR.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 256 {
            crate::diag::record(
                crate::diag::Domain::Tty,
                10,
                idx as u64,
                match &r { Ok(n) => *n as u64, Err(_) => u64::MAX },
                crate::sched::current_pid() as u64,
            );
        }
    }
    r
}
pub fn pty_write_master(idx: usize, data: &[u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.slave_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    let r = ipc_port::port_stream_write(pid, data).map_err(write_error);
    // 取证（0005 §12.89）：tty 把输入写进 master 失败会让整行命令消失
    // （isolation 第二条命令从不执行）。记录 idx/长度/结果。热路径：只入环。
    {
        static NM: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NM.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 64 {
            crate::diag::record(
                crate::diag::Domain::Tty,
                13,
                idx as u64,
                match &r { Ok(n) => *n as u64, Err(_) => u64::MAX },
                data.len() as u64,
            );
        }
    }
    match &r {
        Ok(n) => {
            PTY_BYTES_IN.fetch_add(*n as u64, core::sync::atomic::Ordering::Relaxed);
            // 统一中枢：输入链路第 3 段（写进 pty）。只入环，不打印。
            crate::diag::record(crate::diag::Domain::Input, 3, *n as u64, idx as u64, 0);
        }
        Err(_) => {
            PTY_WRITE_FAILS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
    }
    // pty 通配唤醒：端口 id 随槽位重开而变，按 id 精确唤醒会打空。
    ipc_port::wake_all_port_waiters();
    r
}
pub fn pty_read_slave(idx: usize, buf: &mut [u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.slave_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return Err(PtyError::BadIndex);
    }
    let r = ipc_port::port_stream_read(pid, buf).map_err(read_error);
    if let Ok(n) = &r {
        PTY_BYTES_OUT.fetch_add(*n as u64, core::sync::atomic::Ordering::Relaxed);
        if *n == 0 {
            // EOF 取证（0005 §12.70）：slave 读到 0 会让 login/shell **立刻
            // 退出**（现场 "login exited code=0 restart=yes"）。把两侧引用与
            // 端口写端引用一起打出来，才能区分"master 真关"与"send_refs 被
            // 减成 0"——后者是幽灵 close，端口还开着却永远返回 EOF。
            let (mr, sr) = {
                let g = PTYS.lock();
                g.get(idx).map(|e| (e.master_refs, e.slave_refs)).unwrap_or((0, 0))
            };
            crate::diag::emit(
                crate::diag::Domain::Tty,
                5,
                idx as u64,
                ((mr as u64) << 32) | sr as u64,
                ipc_port::port_send_refs(pid) as u64,
            );
        }
    } else if let Err(e) = &r {
        // 非 WouldBlock 的读错误（BadIndex 等）会被 sys_read 映射成 EIO，
        // shell 侧读循环只会空转重试——必须留下脚印。
        if *e != PtyError::WouldBlock {
            let kind = match e {
                PtyError::BadIndex => 1u64,
                PtyError::BrokenPipe => 2,
                PtyError::Locked => 3,
                PtyError::WouldBlock => 0,
            };
            crate::diag::emit(crate::diag::Domain::Tty, 6, idx as u64, kind, pid as u64);
        }
    }
    r
}
pub fn pty_write_slave(idx: usize, data: &[u8]) -> Result<usize, PtyError> {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.master_rx),
            _ => (false, 0),
        }
    };
    if !used {
        {
            static NB: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if NB.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
                crate::diag::emit(
                    crate::diag::Domain::Tty,
                    11,
                    idx as u64,
                    crate::sched::current_pid() as u64,
                    data.len() as u64,
                );
            }
        }
        return Err(PtyError::BadIndex);
    }
    let r = ipc_port::port_stream_write(pid, data).map_err(write_error);
    // 取证（0005 §12.82）：第二个子进程的 stdout 到不了控制台，先分清是
    // "写进 pty 失败"（EPIPE/EBADF）还是"写进去了但没人排空"。热路径：只入环。
    {
        static NW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NW.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 256 {
            crate::diag::record(
                crate::diag::Domain::Tty,
                9,
                idx as u64,
                match &r { Ok(n) => *n as u64, Err(_) => u64::MAX },
                pid as u64,
            );
        }
    }
    // 同理：tty 的 master 读端(id 也可能变)一并通配唤醒。
    {
        static NA: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NA.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 256 {
            crate::diag::record(
                crate::diag::Domain::Tty,
                12,
                idx as u64,
                match &r { Ok(n) => *n as u64, Err(_) => u64::MAX },
                ipc_port::port_stream_available(pid) as u64,
            );
        }
    }
    ipc_port::wake_all_port_waiters();
    r
}

// --- TIOCSPTLCK / TIOCGPTN ioctl 处理 ---

pub fn pty_locked(idx: usize) -> bool {
/// TIOCSPTLCK：设 locked 标志。
    PTYS.lock().get(idx).map(|e| e.used && e.locked).unwrap_or(false)
}

pub fn pty_unlock(idx: usize) -> bool {
/// unlockpt：解锁 master，允许 open slave。
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.locked = false;
            true
        }
        _ => false,
    }
}

pub fn pty_relock(idx: usize) -> bool {
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.locked = true;
            true
        }
        _ => false,
    }
}

/// 查 slave：按 fd 找 slave，POSIX 经 SYS_PTY_OPEN_SLAVE 打开；VFS /dev
/// 严格解析 "/dev/pts/N"（纯十进制、无多余路径段）。路径穿越防护。
pub fn pty_parse_pts(path: &str) -> Option<usize> {
    let rest = path.strip_prefix("/dev/pts/")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

pub fn pty_slave_open(idx: usize, pid: u32) -> Result<(), PtyError> {
/// 未找到返回 ENOENT；按 pid 找对应 pty（kill 等）。
    let mut g = PTYS.lock();
    let e = g.get_mut(idx).ok_or(PtyError::BadIndex)?;
    if !e.used {
        return Err(PtyError::BadIndex);
    }
    if e.locked {
        return Err(PtyError::Locked);
    }
    e.slave_refs += 1;
    e.fg_pid = pid;
    ipc_port::port_recv_addref(e.slave_rx);
    ipc_port::port_send_addref(e.master_rx);
    Ok(())
}

// --- termios / winsize / 查 pid ioctl 处理 ---

pub fn pty_get_termios(idx: usize) -> Option<Termios> {
    PTYS.lock().get(idx).map(|e| if e.used { e.termios } else { Termios::default_console() })
}

pub fn pty_set_termios(idx: usize, t: &Termios) -> bool {
/// 设 termios：sanitize 后存入 master/slave fd 对应的 termios。
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.termios = *t;
            e.termios.sanitize();
            true
        }
        _ => false,
    }
}

pub fn pty_get_winsize(idx: usize) -> Option<Winsize> {
    PTYS.lock().get(idx).map(|e| if e.used { e.winsize } else { [0; 4] })
}

pub fn pty_set_winsize(idx: usize, ws: &Winsize) -> bool {
    let mut g = PTYS.lock();
    match g.get_mut(idx) {
        Some(e) if e.used => {
            e.winsize = *ws;
            true
        }
        _ => false,
    }
}

pub fn pty_owner_is(idx: usize, pid: u32) -> bool {
/// 查 pid：返回 pty 的 master 持有者 pid（前台 tty）。
    PTYS.lock().get(idx).map(|e| e.used && e.owner == pid).unwrap_or(false)
}

pub fn pty_get_fg_pid(idx: usize) -> u32 {
    PTYS.lock().get(idx).map(|e| if e.used { e.fg_pid } else { 0 }).unwrap_or(0)
}

pub fn pty_set_fg_pid(idx: usize, pid: u32) {
/// 设 pty 的 tcsetpgrp / TIOCGPGRP 前台进程组。
    let mut g = PTYS.lock();
    if let Some(e) = g.get_mut(idx) {
        if e.used {
            e.fg_pid = pid;
        }
    }
}

pub fn pty_query(out: &mut [u8]) -> usize {
/// pty 的 winsize 变更通知（SIGWINCH）；used
    let g = PTYS.lock();
    let mut n = 0usize;
    for e in g.iter() {
        if n + 20 > out.len() {
            break;
        }
        for v in [
            e.used as u32,
            e.gen,
            e.owner,
            e.master_refs,
            e.slave_refs,
        ] {
            out[n..n + 4].copy_from_slice(&v.to_le_bytes());
            n += 4;
        }
    }
    n
}

pub fn pty_stats() -> (usize, usize, usize) {
/// 三元组 (used, master_refs, slave_refs) 管理。
    let g = PTYS.lock();
    let mut used = 0usize;
    let mut m = 0usize;
    let mut s = 0usize;
    for e in g.iter() {
        if e.used {
            used += 1;
            m += e.master_refs as usize;
            s += e.slave_refs as usize;
        }
    }
    (used, m, s)
}

pub fn pty_slave_path(idx: usize, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    let prefix = b"/dev/pts/";
    let mut i = 0;
    while i < prefix.len() && n < out.len() {
        out[n] = prefix[i];
        n += 1;
        i += 1;
    }
    let mut v = idx;
    // 十进制位数上界：usize 最多 20 位，绝不越界写（旧实现固定 8 字节，
    // slot >= 1e8 会 panic）。
    let mut digits = [0u8; 20];
    let mut dc = 0usize;
    if v == 0 {
        digits[0] = b'0';
        dc = 1;
    }
    while v > 0 && dc < digits.len() {
        digits[dc] = b'0' + (v % 10) as u8;
        v /= 10;
        dc += 1;
    }
    // 编号就是 /dev 里的实际号码（pts0 / pts1 …），不补零、不改写：
    // 终端标签显示的名字必须和程序 `ls /dev/pts`、`tty` 看到的一致。
    while dc > 0 && n < out.len() {
        dc -= 1;
        out[n] = digits[dc];
        n += 1;
    }
    n
}

// --- poll 处理 ---

pub fn pty_slave_rx_port(idx: usize) -> u32 {
/// 查 slave_rx port id：sys_read 时 waiter 在此等待。
    PTYS.lock().get(idx).map(|e| if e.used { e.slave_rx } else { 0 }).unwrap_or(0)
}
pub fn pty_master_rx_port(idx: usize) -> u32 {
/// 查 master_rx port id。
    PTYS.lock().get(idx).map(|e| if e.used { e.master_rx } else { 0 }).unwrap_or(0)
}

pub fn pty_master_available(idx: usize) -> usize {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.master_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return 0;
    }
    ipc_port::port_stream_available(pid)
}
pub fn pty_slave_available(idx: usize) -> usize {
    let (used, pid) = {
        let g = PTYS.lock();
        match g.get(idx) {
            Some(e) if e.used => (true, e.slave_rx),
            _ => (false, 0),
        }
    };
    if !used {
        return 0;
    }
    ipc_port::port_stream_available(pid)
}
