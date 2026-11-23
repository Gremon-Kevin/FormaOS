#![feature(restricted_std)]


// ===== SysMgr：系统服务管理器（sysfs 的服务化） =====
//
// 职责：管理所有用户态服务的生命周期、依赖关系和故障恢复。
// 取代传统 sysfs 的"以文件系统接口管理服务"：服务是进程，由 SysMgr
// 直接 fork/exec/waitpid/重启，不暴露任何 sysfs 挂载点。
//
// 服务定义来自配置文件 /Config/system/service.conf（声明式，改配置即增删
// 服务，无需重编译）：
//   # name     path                   restart   [pipefrom]
//   drivermgr  /System/bin/drivermgr  true
//   keybdmgr   /System/bin/keybdmgr   true
//   login      /System/bin/login      true      keybdmgr
//   drvdemo    /System/bin/drvdemo    true
//
//   restart   : 任意退出（含正常退出）都立即重新拉起
//   pipefrom  : 本服务 stdin 重定向为"该服务 stdout"的管道
//               （例：login 的键盘输入来自 keybdmgr 解码输出）
//               管道由 SysMgr 在启动前统一建立；生产者先启动（配置顺序）。
//
// 设备服务（驱动）由 devmgr 管理；本服务只负责用户态服务进程。
// 架构位置：init（PID 1）启动本服务；本服务启动 login/tty 等。
// 崩溃检测（看门狗）在 init 内：init 按进程名查询本服务及其子服务，
// 用内核调度统计（sys_schedstat=349）监测运行时间推进，僵死则 SIGKILL；
// 由本服务的 waitpid 循环捕获退出并按策略重启。
use libc;
use libsystem::util::{put_str, put_u64};
use libtui::{Key, Tui};

// ===== 系统调用（保持 ABI 一致） =====

fn fork() -> i64 { unsafe { libc::fork() as i64 } }

fn waitpid_flags(pid: i64, status: &mut i32, flags: i32) -> i64 {
    unsafe { libc::waitpid(pid as i32, status, flags) as i64 }
}
const WNOHANG: i32 = 1;
fn waitpid_nohang(pid: i64, status: &mut i32) -> i64 {
    waitpid_flags(pid, status, WNOHANG)
}
fn exec(path: &[u8]) -> i64 {
    let argv = [path.as_ptr(), core::ptr::null()];
    unsafe {
        libc::execve(
            path.as_ptr() as *const libc::c_char,
            argv.as_ptr() as *const *const libc::c_char,
            core::ptr::null(),
        ) as i64
    }
}
/// exec 带一个 argv[1]（服务配置 args 列）。
fn exec_argv1(path: &[u8], arg1: *const u8) -> i64 {
    let argv = [path.as_ptr(), arg1, core::ptr::null()];
    unsafe {
        libc::execve(
            path.as_ptr() as *const libc::c_char,
            argv.as_ptr() as *const *const libc::c_char,
            core::ptr::null(),
        ) as i64
    }
}
fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

// ===== devmgr 控制通道（服务间共享内存，P4 按需启动） =====
// sysmgr 创建 "sysmgr-ctl" 共享对象（1 页 SPSC 环形），drivermgr 按名
// attach 后写入 "start <name>" 请求；sysmgr 轮询消费。布局与内核 kbdchan
// 一致：head/tail/cap 在帧头，buf 在偏移 16。
fn devmgr_shm_create(name: &[u8], pages: u64) -> i64 {
    unsafe { libsystem::api::shm_create(name.as_ptr() as *const libc::c_char, pages) }
}
fn devmgr_shm_attach(shm: u64) -> i64 {
    unsafe { libsystem::api::devmgr_attach(shm) }
}
fn svc_register(which: u64, shm: u64) -> i64 {
    unsafe { libsystem::api::svc_register(which, shm) }
}

const CTL_BUF_SIZE: usize = 256;
/// 读取控制通道下一条请求（Phase D port 版）：ctl 请求端口上非阻塞
/// tryrecv。devmgr 的按需启动通知经 port_send 直达，无需回复。
fn ctl_poll(ctl_fd: i32) -> Option<[u8; 128]> {
    let mut msg = [0u8; 128];
    let n = unsafe {
        libsystem::api::port_recv_timeout(ctl_fd as i64, msg.as_mut_ptr(), msg.len(), core::ptr::null_mut(), 0, 0)
    };
    if n <= 0 {
        return None;
    }
    Some(msg)
}

// ===== 服务表（配置文件驱动） =====

const MAX_SERVICES: usize = 16;
const CONF_PATH: &[u8] = b"/Config/system/service.conf\0";

#[derive(Clone, Copy)]
struct Service {
    name: [u8; 32],
    path: [u8; 128],
    restart: bool,
    /// 本服务 stdin 接自该服务 stdout（空 = 不重定向）。
    pipefrom: [u8; 32],
    /// 按需绑定设备类（空 = 随 sysmgr 启动）。非空时由 drivermgr
    /// 发现该类设备后经控制通道请求启动（devmgr -> SysMgr 按需拉起）。
    bindclass: [u8; 16],
    /// 启动参数 argv[1]（空 = 不传参）。
    args: [u8; 64],
    /// 服务身份（DAC）：0 = 保持 root。child 在 exec 前降权。
    uid: u32,
    gid: u16,
    /// 允许启停该服务的用户（owner）；0 = root。运行身份仍是 uid/gid。
    owner: u32,
    /// 启动门（解耦机制）：非空 = fork 前轮询等待该路径出现。
    /// 依赖声明在 service.conf（`after <路径>`），本服务不知道
    /// 路径的含义（例：init 写 /State/.bootready 表示 fixup 完成）。
    after: [u8; 64],
    /// 声明式开关：false = 开机不启动（`enabled false`）。
    enabled: bool,
    /// 开机启动顺序（`order <n>`）；未声明按配置文件顺序。
    order: Option<u32>,
    /// 最近一次退出码 / 信号 / 自动重启次数（运行态，不写配置）。
    last_exit: i32,
    last_signal: i32,
    restarts: u32,
}

impl Service {
    fn empty() -> Self {
        Service { name: [0; 32], path: [0; 128], restart: false, pipefrom: [0; 32], bindclass: [0; 16], args: [0; 64], uid: 0, gid: 0, owner: 0, after: [0; 64], enabled: true, order: None, last_exit: 0, last_signal: 0, restarts: 0 }
    }
    fn is_ondemand(&self) -> bool {
        self.bindclass[0] != 0
    }
}

fn name_eq(a: &[u8], b: &[u8]) -> bool {
    let al = a.iter().position(|&c| c == 0).unwrap_or(a.len());
    let bl = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    al == bl && a[..al] == b[..bl]
}

/// 从配置文件加载服务表。返回服务数。
fn load_services(out: &mut [Service; MAX_SERVICES]) -> usize {
    let mut count = 0usize;
    let fd = unsafe { libc::open((CONF_PATH).as_ptr() as *const libc::c_char, libc::O_RDONLY as libc::c_int, 0) };
    if fd < 0 {
        put_str("[sysmgr] WARN cannot open service.conf\n");
        return 0;
    }
    let mut buf = [0u8; 4096];
    let n = unsafe { libc::read(fd as u32 as i32, (&mut buf).as_mut_ptr() as *mut libc::c_void, (&mut buf).len() as usize) };
    let _ = unsafe { libc::close(fd as u32 as i32) };
    if n <= 0 {
        return 0;
    }
    let data = &buf[..(n as usize).min(buf.len())];
    let mut start = 0usize;
    for i in 0..=data.len() {
        if i != data.len() && data[i] != b'\n' {
            continue;
        }
        let line = &data[start..i];
        start = i + 1;
        // 去注释 / 空行
        let line = if let Some(h) = line.iter().position(|&c| c == b'#') {
            &line[..h]
        } else {
            line
        };
        let mut fields = line.split(|&c| c == b' ' || c == b'\t').filter(|f| !f.is_empty());
        let name = match fields.next() {
            Some(f) => f,
            None => continue,
        };
        if count >= MAX_SERVICES {
            break;
        }
        let mut svc = Service::empty();
        svc.name[..name.len().min(31)].copy_from_slice(&name[..name.len().min(31)]);
        if let Some(path) = fields.next() {
            svc.path[..path.len().min(127)].copy_from_slice(&path[..path.len().min(127)]);
        }
        if let Some(r) = fields.next() {
            svc.restart = r == b"true" || r == b"yes" || r == b"1";
        }
        if let Some(pf) = fields.next() {
            if pf != b"-" {
                svc.pipefrom[..pf.len().min(31)].copy_from_slice(&pf[..pf.len().min(31)]);
            }
        }
        if let Some(bc) = fields.next() {
            if bc != b"-" {
                svc.bindclass[..bc.len().min(15)].copy_from_slice(&bc[..bc.len().min(15)]);
            }
        }
        if let Some(ar) = fields.next() {
            if ar != b"-" {
                svc.args[..ar.len().min(63)].copy_from_slice(&ar[..ar.len().min(63)]);
            }
        }
        // 尾缀关键字字段：`uid <n>` / `gid <n>`（可选，顺序任意）。
        // 存量修复(安全):uid/gid 非数字此前 unwrap_or(0)=保持 root,
        // fail-open。现拒绝启动该服务。
        let mut invalid_cred = false;
        while let Some(tok) = fields.next() {
            if tok == b"uid" {
                if let Some(v) = fields.next() {
                    match parse_num(v) {
                        Some(n) => svc.uid = n,
                        None => { invalid_cred = true; break; }
                    }
                }
            } else if tok == b"gid" {
                if let Some(v) = fields.next() {
                    match parse_num(v) {
                        Some(n) if n <= u16::MAX as u32 => svc.gid = n as u16,
                        _ => { invalid_cred = true; break; }
                    }
                }
            } else if tok == b"owner" {
                if let Some(v) = fields.next() {
                    svc.owner = match v {
                        b"root" => 0,
                        b"user1" => 1000,
                        _ => parse_num(v).unwrap_or(0),
                    };
                }
            } else if tok == b"after" {
                // 启动门:`after <路径>` — fork 前轮询等待该路径出现
                // (start_service 内实现,60s 超时 fail-open)。
                if let Some(v) = fields.next() {
                    svc.after[..v.len().min(63)].copy_from_slice(&v[..v.len().min(63)]);
                }
            } else if tok == b"enabled" {
                if let Some(v) = fields.next() {
                    svc.enabled = v == b"true" || v == b"yes" || v == b"1";
                }
            } else if tok == b"order" {
                if let Some(v) = fields.next() {
                    svc.order = parse_num(v);
                }
            }
        }
        if invalid_cred {
            eprintln!("[sysmgr] service '{}' has invalid uid/gid, refusing to start", core::str::from_utf8(&svc.name).unwrap_or("?"));
            continue;
        }
        out[count] = svc;
        count += 1;
    }
    count
}

fn parse_num(b: &[u8]) -> Option<u32> {
    if b.is_empty() {
        return None;
    }
    let mut v: u32 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((c - b'0') as u32)?;
    }
    Some(v)
}

// ===== 输出（put_str/put_u64 统一来自 libsystem::util） =====

fn put_name(name: &[u8]) {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    let _ = unsafe { libc::write(1 as i32, (&name[..end]).as_ptr() as *const libc::c_void, (&name[..end]).len() as usize) };
}

// ===== 服务启动 =====

/// 为被 pipefrom 引用的服务（生产者）建立管道。返回前把 r/w 存表。
fn build_pipes(services: &[Service], pipe_r: &mut [i32; MAX_SERVICES], pipe_w: &mut [i32; MAX_SERVICES]) {
    for i in 0..services.len() {
        let referenced = services.iter().any(|s| {
            s.pipefrom[0] != 0 && name_eq(&s.pipefrom, &services[i].name)
        });
        if referenced {
            let mut fds = [0i32; 2];
            if unsafe { libc::pipe(fds.as_mut_ptr()) } == 0 {
                pipe_r[i] = fds[0];
                pipe_w[i] = fds[1];
            } else {
                put_str("[sysmgr] pipe failed for ");
                put_name(&services[i].name);
                put_str("\n");
            }
        }
    }
}

/// `after <路径>` 启动门:轮询等待路径出现。60s 超时 fail-open
/// (init 若在 fixup 中途崩溃,服务照常启动,告警暴露)。
fn wait_after_gate(svc: &Service) {
    if svc.after[0] == 0 {
        return;
    }
    for i in 0..600 {
        if unsafe { libc::access(svc.after.as_ptr() as *const libc::c_char, libc::F_OK) } == 0 {
            return;
        }
        let req = libc::timespec { tv_sec: 0, tv_nsec: 100_000_000 };
        let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
    }
    put_str("[sysmgr] WARN after-gate timeout, starting anyway: ");
    put_name(&svc.name);
    put_str("\n");
}

fn start_service(index: usize, services: &[Service], pids: &mut [i64; MAX_SERVICES], pipe_r: &[i32; MAX_SERVICES], pipe_w: &[i32; MAX_SERVICES]) {
    let svc = &services[index];
    wait_after_gate(svc);
    let pid = fork();
    if pid == 0 {
        // 服务启动守卫：只有 sysmgr 拉起的实例才带这个身份。
        libservice::mark(&svc.name);
        // child：服务身份降权（DAC）。先 gid 后 uid；0 = 保持 root。
        // 内核 setuid(root) 会整体替换三元组，故 exec 前一次性完成。
        // 存量修复(安全):此前 `let _ =` 吞返回值——降权失败静默以 root
        // exec(fail-open)。现失败即退出,交由 sysmgr 崩溃退避暴露。
        if svc.gid != 0 && unsafe { libc::setgid(svc.gid as libc::gid_t) } != 0 {
            eprintln!("[sysmgr] setgid({}) failed, aborting service", svc.gid);
            unsafe { libc::_exit(126) };
        }
        if svc.uid != 0 && unsafe { libc::setuid(svc.uid as libc::uid_t) } != 0 {
            eprintln!("[sysmgr] setuid({}) failed, aborting service", svc.uid);
            unsafe { libc::_exit(126) };
        }
        // child：stdin 重定向（pipefrom）
        if svc.pipefrom[0] != 0 {
            for i in 0..services.len() {
                if name_eq(&svc.pipefrom, &services[i].name) {
                    let _ = unsafe { libc::dup2(pipe_r[i] as u32 as i32, 0 as i32) };
                    let _ = unsafe { libc::close(pipe_r[i] as u32 as i32) };
                    let _ = unsafe { libc::close(pipe_w[i] as u32 as i32) };
                    break;
                }
            }
        }
        // child：stdout 重定向（若本服务是管道生产者）
        if pipe_w[index] >= 0 {
            let _ = unsafe { libc::dup2(pipe_w[index] as u32 as i32, 1 as i32) };
            let _ = unsafe { libc::close(pipe_w[index] as u32 as i32) };
            let _ = unsafe { libc::close(pipe_r[index] as u32 as i32) };
        }
        if svc.args[0] != 0 {
            if exec_argv1(&svc.path, svc.args.as_ptr()) < 0 {
                exit(127);
            }
        } else if exec(&svc.path) < 0 {
            exit(127);
        }
        exit(127);
    } else if pid > 0 {
        pids[index] = pid;
        // 整行一次 write：串口同时是测试的权威文本源，内核诊断又是独立写者。
        // 分成 name/pid 多次写会让 `[EV]` 事件插进 `pid=` 与数字之间，
        // 解析 `started fpmd pid=N` 的用例偶发失败（fpmd_kill 现场）。
        let end = svc.name.iter().position(|&b| b == 0).unwrap_or(svc.name.len());
        let name = core::str::from_utf8(&svc.name[..end]).unwrap_or("?");
        put_str(&format!("[sysmgr] started {name} pid={pid}\n"));
        append_log(&svc.name, &format!("started pid={pid}"));
    } else {
        put_str("[sysmgr] fork failed for ");
        put_name(&svc.name);
        put_str("\n");
    }
}

/// 计算开机启动序列：跳过按需服务与 `enabled false`，按 `order` 稳定排序。
/// 返回 (启动数, 停用数)；`disabled` 收集被跳过的服务下标。
fn boot_order(
    services: &[Service],
    boot: &mut [usize; MAX_SERVICES],
    disabled: &mut [usize; MAX_SERVICES],
) -> (usize, usize) {
    let mut boot_n = 0usize;
    let mut disabled_n = 0usize;
    for i in 0..services.len() {
        if services[i].is_ondemand() {
            continue;
        }
        if !services[i].enabled {
            disabled[disabled_n] = i;
            disabled_n += 1;
            continue;
        }
        let key = |idx: usize| (services[idx].order.unwrap_or(u32::MAX), idx);
        let mut at = boot_n;
        while at > 0 && key(boot[at - 1]) > key(i) {
            boot[at] = boot[at - 1];
            at -= 1;
        }
        boot[at] = i;
        boot_n += 1;
    }
    (boot_n, disabled_n)
}

fn exit_code(status: i32) -> i32 {
    (status >> 8) & 0xff
}

// ===== /sys io 服务：响应内核 VFS 转发（POSIX 兼容层，Phase D port 化） =====
// 程序 open/read/stat/readdir /sys/* 时，内核把请求记录发到本服务的请求
// 端口（发布名 "svc:sys"），caps[0] 携带内核回复端口能力；处理后经该
// 能力发回响应记录（correlation 原样回带）。
const IO_DATA_MAX: usize = 80;

/// 响应帧构造：[RecordHeader(what/correlation 原样)][SvcRspBody]。
fn io_rsp_frame(corr: u64, what: u32, err: i32, size: u64, is_dir: bool, data: &[u8]) -> ([u8; 192], usize) {
    // DAC 语义：目录 0755、服务节点 0666（与 devmgr 一致；0444 会在
    // 登录用户降权后挡住 /sys 节点读写）。
    let mode: u16 = if is_dir { 0o755 } else { 0o666 };
    let hdr = abi::ipc::RecordHeader {
        magic: abi::ipc::REC_MAGIC,
        flags: 0,
        what,
        _pad: 0,
        correlation: corr,
        reply_to: 0,
        reserved: 0,
    };
    let mut d = [0u8; IO_DATA_MAX];
    let n = data.len().min(IO_DATA_MAX);
    d[..n].copy_from_slice(&data[..n]);
    let body = abi::ipc::SvcRspBody {
        err,
        size,
        is_dir: is_dir as u8,
        mode,
        ctime: 0,
        mtime: 0,
        dlen: n as u32,
        _pad: 0,
        data: d,
    };
    let mut frame = [0u8; 192];
    unsafe {
        core::ptr::copy_nonoverlapping(
            &hdr as *const abi::ipc::RecordHeader as *const u8,
            frame.as_mut_ptr(),
            abi::ipc::REC_HDR_SIZE,
        );
        core::ptr::copy_nonoverlapping(
            &body as *const abi::ipc::SvcRspBody as *const u8,
            frame.as_mut_ptr().add(abi::ipc::REC_HDR_SIZE),
            core::mem::size_of::<abi::ipc::SvcRspBody>(),
        );
    }
    (frame, abi::ipc::REC_HDR_SIZE + core::mem::size_of::<abi::ipc::SvcRspBody>())
}

/// 服务条目内容：pid/restart/last_exit/last_signal/restarts/enabled。
fn append_log(name: &[u8], text: &str) {
    use std::io::Write as _;
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    let name = String::from_utf8_lossy(&name[..end]);
    let path = format!("/State/services/log/{name}");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{text}");
    }
}

fn service_line(svc: &Service, pid: i64, out: &mut [u8; 160]) -> usize {
    fn put(dst: &mut [u8], at: usize, s: &[u8]) -> usize {
        let n = s.len().min(dst.len().saturating_sub(at));
        dst[at..at + n].copy_from_slice(&s[..n]);
        at + n
    }
    fn put_i(dst: &mut [u8], at: usize, v: i64) -> usize {
        let mut tmp = [0u8; 16];
        let mut n = v;
        let mut i = 15;
        loop {
            tmp[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
            i -= 1;
        }
        put(dst, at, &tmp[i..])
    }
    let mut at = 0;
    at = put(out, at, b"pid=");
    at = put_i(out, at, pid);
    at = put(out, at, b" restart=");
    at = put(out, at, if svc.restart { b"yes" } else { b"no" });
    at = put(out, at, b" enabled=");
    at = put(out, at, if svc.enabled { b"true" } else { b"false" });
    at = put(out, at, b" last_exit=");
    at = put_i(out, at, svc.last_exit as i64);
    at = put(out, at, b" last_signal=");
    at = put_i(out, at, svc.last_signal as i64);
    at = put(out, at, b" restarts=");
    at = put_i(out, at, svc.restarts as i64);
    at = put(out, at, b"\n");
    at
}

/// 处理 /sys 转发请求。
/// 处理一条 /sys 转发请求（port 版）：收一条记录（无消息立即返回，保持
/// waitpid/重启循环粒度），处理后经 caps[0]（内核回复端口能力）发响应。
fn io_serve_port(req_fd: i32, services: &[Service], pids: &[i64; MAX_SERVICES]) {
    let mut buf = [0u8; abi::ipc::SVC_REQ_FRAME];
    let mut rcaps = [0u32; 4];
    let n = unsafe {
        libsystem::api::port_recv_timeout(
            req_fd as i64, buf.as_mut_ptr(), buf.len(), rcaps.as_mut_ptr(), 4, 0,
        )
    };
    if n < (abi::ipc::REC_HDR_SIZE + core::mem::size_of::<abi::ipc::SvcReqBody>()) as i64 {
        return; // 无消息或短帧
    }
    let (what, corr, path, off) = unsafe {
        let rh = &*(buf.as_ptr() as *const abi::ipc::RecordHeader);
        let body = &*(buf.as_ptr().add(abi::ipc::REC_HDR_SIZE) as *const abi::ipc::SvcReqBody);
        let end = body.path.iter().position(|&b| b == 0).unwrap_or(abi::ipc::PATH_LEN);
        (rh.what, rh.correlation, &body.path[..end], body.offset)
    };
    let op = what as u8;

    // Phase P：/proc 与 /State/proc 数据面（内核 procfs 已迁入本服务）。
    let proc_rel = path.strip_prefix(b"/State/proc/")
        .or_else(|| path.strip_prefix(b"/proc/"));
    let proc_root = path == b"/State/proc" || path == b"/proc";
    if proc_root || proc_rel.is_some() {
        let rsp = proc_serve(corr, what, op, proc_rel.unwrap_or(b""), off, proc_root);
        if rcaps[0] != 0 {
            let (frame, len) = rsp;
            unsafe {
                libsystem::api::port_send(rcaps[0] as i64, frame.as_ptr(), len, core::ptr::null(), 0);
                libsystem::api::cap_close(rcaps[0] as i64);
            }
        }
        return;
    }

    let name = match path.strip_prefix(b"/sys/") {
        Some(n) if !n.is_empty() => Some(n),
        _ => None,
    };
    // 按名查服务（未找到索引 = MAX_SERVICES）
    let mut idx = MAX_SERVICES;
    if let Some(nm) = name {
        for i in 0..services.len() {
            if name_eq(&services[i].name, nm) {
                idx = i;
                break;
            }
        }
    }
    let rsp = match op {
        1 => { // exists
            let ok = if name.is_none() {
                path == b"/sys"
            } else {
                idx < services.len()
            };
            io_rsp_frame(corr, what, if ok { 0 } else { 1 }, 0, false, b"")
        }
        2 | 3 => { // stat / read
            if path == b"/sys" {
                if op == 3 {
                    io_rsp_frame(corr, what, 5, 0, true, b"") // read dir -> EISDIR
                } else {
                    io_rsp_frame(corr, what, 0, 0, true, b"")
                }
            } else if idx < services.len() {
                let mut line = [0u8; 160];
                let ln = service_line(&services[idx], pids[idx], &mut line);
                // 信息节点一次性内容：offset >= len 即 EOF（同 devmgr）。
                if op == 3 && off >= ln as u64 {
                    io_rsp_frame(corr, what, 0, 0, false, b"")
                } else {
                    io_rsp_frame(corr, what, 0, ln as u64, false, &line[..ln])
                }
            } else {
                io_rsp_frame(corr, what, 1, 0, false, b"") // 服务不存在 -> ENOENT（与 devmgr 一致）
            }
        }
        4 => { // readdir
            if path == b"/sys" {
                let mut list = [0u8; IO_DATA_MAX];
                let mut n2 = 0usize;
                for i in 0..services.len() {
                    let end = services[i].name.iter().position(|&b| b == 0).unwrap_or(services[i].name.len());
                    if n2 + end + 1 > IO_DATA_MAX {
                        break;
                    }
                    list[n2..n2 + end].copy_from_slice(&services[i].name[..end]);
                    n2 += end;
                    list[n2] = b'\n';
                    n2 += 1;
                }
                io_rsp_frame(corr, what, 0, n2 as u64, true, &list[..n2])
            } else {
                io_rsp_frame(corr, what, 4, 0, false, b"")
            }
        }
        6 => { // open：exists + is_dir 合并（open 内单次 rpc，避免多调用点互踩）
            if path == b"/sys" {
                io_rsp_frame(corr, what, 0, 0, true, b"")
            } else if idx < services.len() {
                io_rsp_frame(corr, what, 0, 0, false, b"")
            } else {
                io_rsp_frame(corr, what, 1, 0, false, b"") // 服务不存在 -> ENOENT（与 devmgr 一致）
            }
        }
        5 => { // is_dir
            io_rsp_frame(corr, what, 0, 0, path == b"/sys", b"")
        }
        _ => io_rsp_frame(corr, what, 4, 0, false, b""), // EINVAL
    };
    // 响应发送：caps[0] = 内核回复端口能力（用完即关）。
    if rcaps[0] != 0 {
        let (frame, len) = rsp;
        unsafe {
            libsystem::api::port_send(rcaps[0] as i64, frame.as_ptr(), len, core::ptr::null(), 0);
            libsystem::api::cap_close(rcaps[0] as i64);
        }
    }
}

// sysmgr 前台管理 TUI（bare 运行、非 daemon 模式）。
//
// 交互基线见 docs/design-proposals/0007-management-tui.md：
// - 与 config 相同的 libtui 帧/页栈/底栏/模态确认；
// - 操作项两段式：Space/Enter 进入，←/→ 切换，Enter 执行 action；
// - Esc 只退出当前菜单层级，主页面不退出；退出只能选“退出程序”操作项。

use std::collections::BTreeMap;

#[derive(Clone)]
struct ServiceView {
    name: String,
    path: String,
    enabled: bool,
    restart: bool,
    uid: u32,
    gid: u32,
    owner: u32,
    after: String,
    pid: u32,
    ondemand: bool,
    rank: usize,
}

#[derive(Clone)]
enum TuiPage {
    List,
    Detail(String),
    Logs(String),
    Help,
}

fn buf_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn tui_top(left: &str, right: &str, cols: usize) -> String {
    let used = libtui::width(left) + libtui::width(right);
    let pad = cols.saturating_sub(used + 2).max(1);
    format!("  {}{}{}", left, " ".repeat(pad), right)
}

fn tui_rule(cols: usize) -> String {
    format!("  {}", "─".repeat(cols.saturating_sub(4)))
}

fn service_pid_tui(name: &str) -> u32 {
    let Ok(text) = std::fs::read_to_string(format!("/sys/{name}")) else {
        return 0;
    };
    let Some(rest) = text.trim().strip_prefix("pid=") else {
        return 0;
    };
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn tui_ctl(action: &str, name: &str) -> Result<(), String> {
    let mut cap: u32 = 0;
    let rc = unsafe { libsystem::api::ns_lookup(b"svc:ctl\0".as_ptr(), &mut cap) };
    if rc < 0 {
        return Err("sysmgr 控制端口不可用".to_string());
    }
    let token = current_token().unwrap_or_default();
    let payload = format!("{action} {name} {token}");
    let rc = unsafe {
        libsystem::api::port_send(
            cap as i64,
            payload.as_ptr(),
            payload.len(),
            core::ptr::null(),
            0,
        )
    };
    if rc < 0 {
        Err(format!("控制请求失败 ({rc})"))
    } else {
        Ok(())
    }
}

fn token_path(uid: u32) -> String {
    format!("/State/services/ctl/{uid}.token")
}

fn current_token() -> Option<String> {
    std::fs::read_to_string(token_path(unsafe { libc::geteuid() }))
        .ok()
        .map(|text| text.trim().to_string())
}

fn make_token(uid: u32) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let mut x = now ^ ((std::process::id() as u64) << 32) ^ uid as u64;
    let mut out = String::new();
    for _ in 0..4 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push_str(&format!("{x:016x}"));
    }
    out
}

fn ensure_tokens() -> Vec<(u32, String)> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::create_dir_all("/State/services/ctl");
    let mut out = Vec::new();
    for uid in [0u32, 1000u32] {
        let path = token_path(uid);
        if let Ok(text) = std::fs::read_to_string(&path) {
            let token = text.trim().to_string();
            if token.len() == 64 {
                out.push((uid, token));
                continue;
            }
        }
        let token = make_token(uid);
        if std::fs::write(&path, &token).is_ok() {
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            unsafe {
                let _ = libc::chown(path.as_ptr() as *const libc::c_char, uid, 0);
            }
            out.push((uid, token));
        }
    }
    out
}

fn auth_token(tokens: &[(u32, String)], token: &str) -> Option<u32> {
    tokens
        .iter()
        .find(|(_, value)| value == token)
        .map(|(uid, _)| *uid)
}

fn tui_is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

fn tui_uid() -> u32 {
    unsafe { libc::geteuid() }
}

fn tui_can_control(view: &ServiceView) -> bool {
    let uid = tui_uid();
    uid == 0 || uid == view.owner
}

fn load_service_views() -> Vec<ServiceView> {
    let mut services = [Service::empty(); MAX_SERVICES];
    let n = load_services(&mut services);
    let mut boot = [0usize; MAX_SERVICES];
    let mut disabled = [0usize; MAX_SERVICES];
    let (boot_n, disabled_n) = boot_order(&services[..n], &mut boot, &mut disabled);
    let mut rank = [usize::MAX; MAX_SERVICES];
    for (r, &i) in boot[..boot_n].iter().enumerate() {
        rank[i] = r;
    }
    for &i in &disabled[..disabled_n] {
        rank[i] = 1000 + i;
    }
    for i in 0..n {
        if rank[i] == usize::MAX {
            rank[i] = 2000 + i;
        }
    }
    let mut views: Vec<ServiceView> = services[..n]
        .iter()
        .enumerate()
        .map(|(i, svc)| {
            let name = buf_string(&svc.name);
            ServiceView {
                pid: service_pid_tui(&name),
                name,
                path: buf_string(&svc.path),
                enabled: svc.enabled,
                restart: svc.restart,
                uid: svc.uid,
                gid: svc.gid as u32,
                owner: svc.owner,
                after: buf_string(&svc.after),
                ondemand: svc.is_ondemand(),
                rank: rank[i],
            }
        })
        .collect();
    views.sort_by_key(|svc| (svc.rank, svc.name.clone()));
    views
}

fn effective_enabled(view: &ServiceView, pending: &BTreeMap<String, bool>) -> bool {
    pending.get(&view.name).copied().unwrap_or(view.enabled)
}

fn visible_views<'a>(
    views: &'a [ServiceView],
    filter: &str,
) -> Vec<&'a ServiceView> {
    let needle = filter.to_lowercase();
    views
        .iter()
        .filter(|view| {
            needle.is_empty()
                || view.name.to_lowercase().contains(&needle)
                || view.path.to_lowercase().contains(&needle)
        })
        .collect()
}

fn build_list(
    views: &[ServiceView],
    pending: &BTreeMap<String, bool>,
    filter: &str,
    cols: usize,
) -> (Vec<String>, Vec<usize>, Vec<usize>, String, String) {
    let visible = visible_views(views, filter);
    let mut lines = Vec::new();
    lines.push(tui_top(
        "系统管理器 · 服务",
        if tui_is_root() { "root" } else { "只读" },
        cols,
    ));
    lines.push(tui_rule(cols));
    lines.push(if filter.is_empty() {
        String::new()
    } else {
        format!("  查找: {filter}")
    });

    let mut table = libtui::Table::new(vec![
        libtui::Column::fixed("名称", 14),
        libtui::Column::fixed("mode", 10),
        libtui::Column::fixed("state", 9),
        libtui::Column::right("pid", 6),
        libtui::Column::flex("path", 1),
        libtui::Column::right("restart", 8),
    ])
    .empty("（没有匹配的服务）");
    for view in &visible {
        let enabled = effective_enabled(view, pending);
        let pending_mark = if pending.contains_key(&view.name) { " *" } else { "" };
        let mode = if !enabled {
            "disabled"
        } else if view.ondemand {
            "ondemand"
        } else {
            "boot"
        };
        let state = if !enabled {
            "disabled"
        } else if view.pid != 0 {
            "running"
        } else {
            "stopped"
        };
        let row = libtui::Row::new(vec![
            format!("{}{}", view.name, pending_mark),
            mode.to_string(),
            state.to_string(),
            view.pid.to_string(),
            view.path.clone(),
            if view.restart { "yes" } else { "no" }.to_string(),
        ]);
        table = table.row(if pending_mark.is_empty() {
            row
        } else {
            row.italic()
        });
    }
    let render = table.render(cols);
    let offset = lines.len();
    lines.extend(render.lines);
    let selectable = render.selectable.iter().map(|i| i + offset).collect();
    let italic = render.italic.iter().map(|i| i + offset).collect();
    lines.push(String::new());
    lines.push("  说明：修改在“保存”前不写入；开机顺序按本表顺序显示。".to_string());
    (
        lines,
        selectable,
        italic,
        "  ↑/↓ 移动   Enter 详情   / 查找   ? 帮助   Ctrl-C 退出".to_string(),
        String::new(),
    )
}

fn build_detail(
    view: &ServiceView,
    pending: &BTreeMap<String, bool>,
    cols: usize,
) -> (Vec<String>, Vec<usize>, Vec<usize>, String, String) {
    let enabled = effective_enabled(view, pending);
    let mark = if pending.contains_key(&view.name) { " *" } else { "" };
    let mut lines = Vec::new();
    lines.push(tui_top(
        &format!("系统管理器 › 服务 › {}{}", view.name, mark),
        if tui_is_root() { "root" } else { "只读" },
        cols,
    ));
    lines.push(tui_rule(cols));
    lines.push(String::new());

    let mut fields = libtui::Table::new(vec![
        libtui::Column::fixed("项目", 12),
        libtui::Column::flex("值", 3),
        libtui::Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    fields = fields
        .row(libtui::Row::plain(vec![
            "名称".into(),
            view.name.clone(),
            String::new(),
        ]))
        .row(libtui::Row::plain(vec![
            "路径".into(),
            view.path.clone(),
            String::new(),
        ]))
        .row(libtui::Row::plain(vec![
            "owner".into(),
            if view.owner == 0 {
                "root".into()
            } else if view.owner == 1000 {
                "user1".into()
            } else {
                view.owner.to_string()
            },
            "启停授权（owner）".into(),
        ]))
        .row(libtui::Row::plain(vec![
            "运行身份".into(),
            format!("{} / {}", view.uid, view.gid),
            "uid / gid".into(),
        ]))
        .row(libtui::Row::plain(vec![
            "enabled".into(),
            format!("{}{}", if enabled { "yes" } else { "no" }, mark),
            "保存后写 service.conf".into(),
        ]))
        .row(libtui::Row::plain(vec![
            "依赖".into(),
            if view.after.is_empty() { "-".into() } else { view.after.clone() },
            "启动门控".into(),
        ]))
        .row(libtui::Row::plain(vec![
            "state".into(),
            if !enabled {
                "disabled".into()
            } else if view.pid != 0 {
                "running".into()
            } else {
                "stopped".into()
            },
            "来自 /sys + pid".into(),
        ]))
        .row(libtui::Row::plain(vec![
            "pid".into(),
            view.pid.to_string(),
            String::new(),
        ]));
    let field_render = fields.render(cols);
    lines.extend(field_render.lines);
    lines.push(String::new());
    lines.push("  操作".to_string());

    let root = tui_is_root();
    let control = tui_can_control(view);
    let mut ops: Vec<(&str, String, bool)> = vec![
        (
            "运行状态",
            format!("[{}]", if view.pid != 0 { "running" } else { "stopped" }),
            control,
        ),
        ("重启", "[执行]".to_string(), control),
        (
            "开机启动",
            format!("[{}]", if enabled { "on" } else { "off" }),
            root,
        ),
        ("日志", "[查看]".to_string(), true),
    ];
    if !pending.is_empty() {
        ops.push(("保存", "[执行]".to_string(), root));
        ops.push(("撤销", "[执行]".to_string(), root));
    }
    let mut op_table = libtui::Table::new(vec![
        libtui::Column::fixed("操作", 12),
        libtui::Column::fixed("值", 18),
        libtui::Column::flex("说明", 1),
    ])
    .header(false)
    .rule(false);
    for (label, value, allowed) in ops {
        let note = if !allowed {
            "只读"
        } else if label == "保存" {
            "写入 service.conf 并通知 sysmgr"
        } else if label == "撤销" {
            "丢弃暂存修改"
        } else {
            ""
        };
        let row = libtui::Row::new(vec![
            label.to_string(),
            if allowed { value } else { "[—]".to_string() },
            note.to_string(),
        ]);
        op_table = op_table.row(if !pending.is_empty() && label == "保存" {
            row.italic()
        } else {
            row
        });
    }
    let offset = lines.len();
    let op_render = op_table.render(cols);
    lines.extend(op_render.lines);
    let selectable = op_render.selectable.iter().map(|i| i + offset).collect();
    let italic = op_render.italic.iter().map(|i| i + offset).collect();
    (
        lines,
        selectable,
        italic,
        "  ↑/↓ 选择   Space/Enter 进入   ←/→ 切换   Enter 执行   Esc 返回   Ctrl-C 退出"
            .to_string(),
        if pending.is_empty() {
            String::new()
        } else {
            format!("{} 项未保存：选中“保存”后才会写入", pending.len())
        },
    )
}

fn build_logs(name: &str, cols: usize) -> (Vec<String>, Vec<usize>, Vec<usize>, String, String) {
    let mut lines = Vec::new();
    lines.push(tui_top(&format!("系统管理器 › 服务 › {name} › 日志"), "只读", cols));
    lines.push(tui_rule(cols));
    lines.push(String::new());
    let path = format!("/State/services/log/{name}");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let all: Vec<&str> = text.lines().collect();
            let start = all.len().saturating_sub(30);
            for line in &all[start..] {
                lines.push(format!("  {line}"));
            }
            if all.is_empty() {
                lines.push("  （日志为空）".to_string());
            }
        }
        Err(_) => {
            lines.push(format!("  日志尚未采集：{path}"));
            lines.push("  sysmgr ring buffer 接入后在此显示。".to_string());
        }
    }
    lines.push(String::new());
    lines.push("  Esc 返回   Ctrl-C 退出".to_string());
    (
        lines,
        Vec::new(),
        Vec::new(),
        "  ↑/↓/PgUp/PgDn 滚动   Esc 返回   Ctrl-C 退出".to_string(),
        String::new(),
    )
}

fn build_help(cols: usize) -> (Vec<String>, Vec<usize>, Vec<usize>, String, String) {
    let lines = vec![
        tui_top("System Manager › 帮助", "只读", cols),
        tui_rule(cols),
        String::new(),
        "  键位".to_string(),
        "    ↑/↓            移动".to_string(),
        "    Space/Enter    进入当前操作项".to_string(),
        "    ←/→            切换开关/选择值".to_string(),
        "    Enter          执行 action（已进入操作项时）".to_string(),
        "    Esc            退出当前项/返回上一级；主页面不退出".to_string(),
        "    /              查找服务".to_string(),
        "    ?              本帮助".to_string(),
        "    Ctrl-C         退出程序".to_string(),
        String::new(),
        "  说明".to_string(),
        "    enabled 修改先暂存，详情页选中“保存”后才写入 service.conf。".to_string(),
        "    启动顺序按服务表格顺序显示；按需服务标为 ondemand。".to_string(),
        "    start/stop/restart 是运行态动作，立即通过 svc:ctl 执行。".to_string(),
        String::new(),
        "  Esc 返回   Ctrl-C 退出".to_string(),
    ];
    (
        lines,
        Vec::new(),
        Vec::new(),
        "  Esc 返回   Ctrl-C 退出".to_string(),
        String::new(),
    )
}

fn save_pending(pending: &mut BTreeMap<String, bool>) -> Result<(), String> {
    for (name, enabled) in pending.iter() {
        libconfig::write_service(
            libconfig::SERVICE_CONF,
            name,
            "enabled",
            Some(if *enabled { "true" } else { "false" }),
            false,
        )?;
        tui_ctl(if *enabled { "enable" } else { "disable" }, name)?;
    }
    pending.clear();
    Ok(())
}

fn apply_detail_op(
    tui: &Tui,
    view: &ServiceView,
    op: usize,
    delta: i8,
    pending: &mut BTreeMap<String, bool>,
    message: &mut String,
) -> Option<TuiPage> {
    let pending_save = !pending.is_empty();
    match op {
        0 => {
            if !tui_can_control(view) {
                *message = "只读：不是该服务 owner".to_string();
                return None;
            }
            let action = if view.pid != 0 { "stop" } else { "start" };
            match tui_ctl(action, &view.name) {
                Ok(()) => *message = format!("{action} {}", view.name),
                Err(e) => *message = e,
            }
            None
        }
        1 => {
            if !tui_can_control(view) {
                *message = "只读：不是该服务 owner".to_string();
                return None;
            }
            if delta != 0 {
                return None;
            }
            if let Err(e) = tui_ctl("stop", &view.name) {
                *message = e;
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            match tui_ctl("start", &view.name) {
                Ok(()) => *message = format!("restart {}", view.name),
                Err(e) => *message = e,
            }
            None
        }
        2 => {
            if !tui_is_root() {
                *message = "只读：该操作需要 root".to_string();
                return None;
            }
            let next = !effective_enabled(view, pending);
            pending.insert(view.name.clone(), next);
            *message = format!(
                "已暂存 {} enabled={}（保存后生效）",
                view.name,
                if next { "true" } else { "false" }
            );
            None
        }
        3 => {
            if delta == 0 {
                Some(TuiPage::Logs(view.name.clone()))
            } else {
                None
            }
        }
        4 if pending_save => {
            if !tui_is_root() {
                *message = "只读：该操作需要 root".to_string();
                return None;
            }
            match save_pending(pending) {
                Ok(()) => *message = "已保存 service.conf".to_string(),
                Err(e) => *message = e,
            }
            None
        }
        5 if pending_save => {
            pending.clear();
            *message = "已撤销未保存修改".to_string();
            None
        }
        _ => None,
    }
}

fn tui_main(mut tui: Tui) -> i32 {
    let mut page = TuiPage::List;
    let mut selected = 0usize;
    let mut focus = false;
    let mut filter = String::new();
    let mut pending: BTreeMap<String, bool> = BTreeMap::new();
    let mut message: Option<String> = None;

    loop {
        let views = load_service_views();
        let visible = visible_views(&views, &filter);
        let (lines, selectable, italic, menu, default_status) = match &page {
            TuiPage::List => build_list(&views, &pending, &filter, tui.cols()),
            TuiPage::Detail(name) => match views.iter().find(|view| &view.name == name) {
                Some(view) => build_detail(view, &pending, tui.cols()),
                None => {
                    page = TuiPage::List;
                    continue;
                }
            },
            TuiPage::Logs(name) => build_logs(name, tui.cols()),
            TuiPage::Help => build_help(tui.cols()),
        };
        if selected >= selectable.len() {
            selected = selectable.len().saturating_sub(1);
        }
        let status = message.take().unwrap_or_else(|| {
            if !pending.is_empty() {
                format!("{} 项未保存 · 详情页选中“保存”后写入", pending.len())
            } else if focus {
                "已进入操作项：←/→ 切换，Enter 执行，Esc 退出".to_string()
            } else if !filter.is_empty() {
                format!("查找: {filter}")
            } else {
                default_status
            }
        });
        let highlight = selectable.get(selected).copied();
        let lines: Vec<String> = lines.iter().map(|line| libtui::i18n::tr_text(line)).collect();
        let menu = libtui::i18n::tr_text(&menu);
        let status = libtui::i18n::tr_text(&status);
        tui.frame(&lines, highlight, &italic, &menu, &status);

        let key = tui.read_key();
        match key {
            Key::CtrlC => {
                let quit = if pending.is_empty() {
                    true
                } else {
                    tui.confirm_dialog("退出 sysmgr", "有未保存修改，退出并丢弃？")
                };
                if quit {
                    tui.leave();
                    return 0;
                }
            }
            Key::Char('q') => {}
            Key::Up | Key::Char('k') => {
                if selected > 0 {
                    selected -= 1;
                }
                focus = false;
            }
            Key::Down | Key::Char('j') => {
                if selected + 1 < selectable.len() {
                    selected += 1;
                }
                focus = false;
            }
            Key::Home => {
                selected = 0;
                focus = false;
            }
            Key::End => {
                selected = selectable.len().saturating_sub(1);
                focus = false;
            }
            Key::PageUp => {
                selected = selected.saturating_sub(10);
                focus = false;
            }
            Key::PageDown => {
                selected = (selected + 10).min(selectable.len().saturating_sub(1));
                focus = false;
            }
            Key::Esc => {
                if focus {
                    focus = false;
                } else if !matches!(page, TuiPage::List) {
                    page = TuiPage::List;
                    selected = 0;
                }
            }
            Key::Char('/') => {
                if let Some(text) = tui.prompt("查找", &filter) {
                    filter = text;
                    selected = 0;
                    focus = false;
                }
            }
            Key::Char('?') => {
                page = TuiPage::Help;
                selected = 0;
                focus = false;
            }
            Key::Char(' ') | Key::Enter => match &page {
                TuiPage::List => {
                    if selected < visible.len() {
                        page = TuiPage::Detail(visible[selected].name.clone());
                        selected = 0;
                        focus = false;
                    }
                }
                TuiPage::Detail(name) => {
                    let Some(view) = views.iter().find(|view| &view.name == name) else {
                        page = TuiPage::List;
                        continue;
                    };
                    if !focus {
                        focus = true;
                    } else {
                        let mut msg = String::new();
                        let next =
                            apply_detail_op(&tui, view, selected, 0, &mut pending, &mut msg);
                        if !msg.is_empty() {
                            message = Some(msg);
                        }
                        if let Some(next) = next {
                            page = next;
                            selected = 0;
                            focus = false;
                        }
                    }
                }
                TuiPage::Logs(_) | TuiPage::Help => {}
            },
            Key::Left | Key::Right => {
                if let TuiPage::Detail(name) = &page {
                    if focus {
                        if let Some(view) = views.iter().find(|view| &view.name == name) {
                            let delta = if key == Key::Left { -1 } else { 1 };
                            let mut msg = String::new();
                            let _ = apply_detail_op(
                                &tui,
                                view,
                                selected,
                                delta,
                                &mut pending,
                                &mut msg,
                            );
                            if !msg.is_empty() {
                                message = Some(msg);
                            }
                        }
                    }
                }
            }
            Key::Mouse(event) if event.wheel != 0 => {
                if event.wheel < 0 {
                    if selected + 1 < selectable.len() {
                        selected += 1;
                    }
                } else if selected > 0 {
                    selected -= 1;
                }
                focus = false;
            }
            Key::Mouse(event) if !event.release => {
                if let Some(position) = selectable.iter().position(|line| *line == event.y) {
                    match &page {
                        TuiPage::List => {
                            if position < visible.len() {
                                if selected == position {
                                    page = TuiPage::Detail(visible[position].name.clone());
                                    selected = 0;
                                    focus = false;
                                } else {
                                    selected = position;
                                    focus = false;
                                }
                            }
                        }
                        TuiPage::Detail(name) => {
                            let Some(view) = views.iter().find(|view| &view.name == name) else {
                                page = TuiPage::List;
                                continue;
                            };
                            if selected == position && focus {
                                let mut msg = String::new();
                                let next = apply_detail_op(
                                    &tui,
                                    view,
                                    selected,
                                    0,
                                    &mut pending,
                                    &mut msg,
                                );
                                if !msg.is_empty() {
                                    message = Some(msg);
                                }
                                if let Some(next) = next {
                                    page = next;
                                    selected = 0;
                                    focus = false;
                                }
                            } else {
                                selected = position;
                                focus = true;
                            }
                        }
                        TuiPage::Logs(_) | TuiPage::Help => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn mgmt_serve_port(
    fd: i32,
    services: &[Service],
    pids: &[i64; MAX_SERVICES],
    tokens: &[(u32, String)],
) {
    let mut buf = [0u8; 512];
    let mut rcaps = [0u32; 4];
    let n = unsafe {
        libsystem::api::port_recv_timeout(
            fd as i64,
            buf.as_mut_ptr(),
            buf.len(),
            rcaps.as_mut_ptr(),
            4,
            0,
        )
    };
    if n <= 0 {
        return;
    }
    let req = &buf[..n as usize];
    let mut fields = req.split(|&b| b == b' ' || b == b'\n');
    let verb = fields.next().unwrap_or(b"");
    let name = fields.next().unwrap_or(b"");
    let token = fields.next().unwrap_or(b"");
    let token = core::str::from_utf8(token).unwrap_or("");
    let mut out = String::new();
    if auth_token(tokens, token).is_none() {
        out.push_str("status=denied\nerror=bad token\n");
    } else {
        out.push_str("status=ok\n");
        match verb {
            b"list" => {
                for i in 0..services.len() {
                    let svc = &services[i];
                    out.push_str(&format!(
                        "name={} enabled={} pid={} owner={} state={} last_exit={} last_signal={} restarts={}\n",
                        buf_string(&svc.name),
                        svc.enabled,
                        pids[i],
                        svc.owner,
                        if !svc.enabled {
                            "disabled"
                        } else if pids[i] != 0 {
                            "running"
                        } else {
                            "stopped"
                        },
                        svc.last_exit,
                        svc.last_signal,
                        svc.restarts
                    ));
                }
            }
            b"get" => {
                let wanted = core::str::from_utf8(name).unwrap_or("");
                let mut found = false;
                for i in 0..services.len() {
                    if buf_string(&services[i].name) == wanted {
                        let svc = &services[i];
                        out.push_str(&format!(
                            "name={} path={} enabled={} order={} owner={} uid={} gid={} pid={} state={} last_exit={} last_signal={} restarts={}\n",
                            wanted,
                            buf_string(&svc.path),
                            svc.enabled,
                            svc.order.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            svc.owner,
                            svc.uid,
                            svc.gid,
                            pids[i],
                            if !svc.enabled {
                                "disabled"
                            } else if pids[i] != 0 {
                                "running"
                            } else {
                                "stopped"
                            },
                            svc.last_exit,
                            svc.last_signal,
                            svc.restarts
                        ));
                        found = true;
                        break;
                    }
                }
                if !found {
                    out.push_str("error=not found\n");
                }
            }
            b"logs" => {
                let wanted = core::str::from_utf8(name).unwrap_or("");
                match std::fs::read_to_string(format!("/State/services/log/{wanted}")) {
                    Ok(text) => out.push_str(&text),
                    Err(_) => out.push_str("(no log collected yet)\n"),
                }
            }
            _ => out.push_str("error=unknown verb\n"),
        }
    }
    if rcaps[0] != 0 {
        unsafe {
            libsystem::api::port_send(
                rcaps[0] as i64,
                out.as_ptr(),
                out.len(),
                core::ptr::null(),
                0,
            );
            libsystem::api::cap_close(rcaps[0] as i64);
        }
    }
}

fn main() {
    libtui::i18n::init_from_system();
    // multicall（Phase Q）：带子命令 = 原生查询 CLI，直达结构化 ABI
    //（KSTAT/PROC_INFO/NS_LIST_EX），完全不经 /proc //dev 路径。
    // 无参数 = 守护模式（boot 由 init 拉起）。
    let mut ai = std::env::args();
    let _ = ai.next();
    if let Some(cmd) = ai.next() {
        if cmd == "--help" || cmd == "-h" || cmd == "help" {
            print_help();
            return;
        }
        let rest: Vec<String> = ai.collect();
        let arg = if rest.is_empty() {
            None
        } else {
            Some(rest.join(" "))
        };
        cli_main(&cmd, arg.as_deref());
        return;
    }
    if std::env::var("FORMA_SERVICE").ok().as_deref() != Some("sysmgr") {
        // 守护进程与管理界面一体：shell 直接运行进入全屏服务 TUI。
        // 无 TTY 时回退到文本服务表，保持脚本/串口可用。
        if let Some(mut tui) = Tui::enter() {
            // 串口/QEMU 的 TIOCGWINSZ 常回退 80x24；用 tty 的真实 UCR 网格覆盖。
            let (mut cols, mut rows) = (0u16, 0u16);
            if unsafe { libsystem::api::console_size(&mut cols, &mut rows) } == 1 {
                tui.resize(cols as usize, rows as usize);
            }
            let _ = tui_main(tui);
            return;
        }
        cli_main("services", None);
        cli_out(b"sysmgr: daemon mode is managed by init\n");
        return;
    }

    let mut services = [Service::empty(); MAX_SERVICES];
    let n = load_services(&mut services);
    // 服务清单明细从配置可见;仅输出汇总,避免串口刷屏。
    let _ = &services[..n];

    // 预建生产者管道（配置顺序保证生产者先于消费者启动）。
    let mut pipe_r = [-1i32; MAX_SERVICES];
    let mut pipe_w = [-1i32; MAX_SERVICES];
    build_pipes(&services[..n], &mut pipe_r, &mut pipe_w);

    // 控制端口（Phase D）：发布 "svc:ctl"，devmgr 的按需启动通知直达。
    let ctl_fd: i32 = {
        let fd = unsafe { libsystem::api::port_create(0) };
        if fd < 0 {
            put_str("[sysmgr] ctl port create failed err=");
            put_u64((-fd) as u64);
            put_str("\n");
            -1
        } else {
            let ns = unsafe { libsystem::api::ns_create(abi::ipc::SVC_NS_CTL.as_ptr()) };
            if ns < 0 {
                put_str("[sysmgr] ctl ns create failed err=");
                put_u64((-ns) as u64);
                put_str("\n");
                -1
            } else {
                let r = unsafe { libsystem::api::ns_register(ns, fd) };
                if r < 0 {
                    put_str("[sysmgr] ctl ns register failed err=");
                    put_u64((-r) as u64);
                    put_str("\n");
                    -1
                } else {
                    fd as i32
                }
            }
        }
    };

    // /sys 请求端口（Phase D）：发布 "svc:sys"，内核 VFS 转发 /sys 访问到此。
    let io_fd: i32 = {
        let fd = unsafe { libsystem::api::port_create(0) };
        if fd < 0 {
            put_str("[sysmgr] io port create failed err=");
            put_u64((-fd) as u64);
            put_str("\n");
            -1
        } else {
            let ns = unsafe { libsystem::api::ns_create(abi::ipc::SVC_NS_SYS.as_ptr()) };
            if ns < 0 {
                put_str("[sysmgr] io ns create failed err=");
                put_u64((-ns) as u64);
                put_str("\n");
                -1
            } else {
                let r = unsafe { libsystem::api::ns_register(ns, fd) };
                if r < 0 {
                    put_str("[sysmgr] io ns register failed err=");
                    put_u64((-r) as u64);
                    put_str("\n");
                    -1
                } else {
                    fd as i32
                }
            }
        }
    };

    // 管理协议端口：svc:mgmt（request/reply，只读 list/get/logs）。
    let mgmt_fd: i32 = {
        let fd = unsafe { libsystem::api::port_create(0) };
        if fd < 0 {
            -1
        } else {
            let ns = unsafe { libsystem::api::ns_create(abi::ipc::SVC_NS_MGMT.as_ptr()) };
            if ns < 0 {
                -1
            } else if unsafe { libsystem::api::ns_register(ns, fd) } < 0 {
                -1
            } else {
                fd as i32
            }
        }
    };

    let mut pids = [0i64; MAX_SERVICES];
    let _ = std::fs::create_dir_all("/State/services/log");
    let mut stopped = [false; MAX_SERVICES];
    let tokens = ensure_tokens();
    let mut boot = [0usize; MAX_SERVICES];
    let mut disabled = [0usize; MAX_SERVICES];
    let (boot_n, disabled_n) = boot_order(&services[..n], &mut boot, &mut disabled);
    for &i in &disabled[..disabled_n] {
        put_str("[sysmgr] disabled ");
        put_name(&services[i].name);
        put_str("\n");
    }
    for &i in &boot[..boot_n] {
        start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
    }

    // 崩溃退避状态：crash_loop[i] = 上次崩溃时的主循环轮数（每轮 ~10ms）。
    let mut loop_count: u64 = 0;
    let mut crash_count: [u32; 16] = [0; 16];
    let mut crash_loop: [u64; 16] = [0; 16];

    loop {
        loop_count = loop_count.wrapping_add(1);
        // /sys 转发：响应内核 VFS 对 /sys/* 的访问。
        if io_fd >= 0 {
            io_serve_port(io_fd, &services[..n], &pids);
        }
        if mgmt_fd >= 0 {
            mgmt_serve_port(mgmt_fd, &services[..n], &pids, &tokens);
        }
        // 消费控制端口请求：devmgr 请求按需启动驱动服务。
        if ctl_fd >= 0 {
            if let Some(msg) = ctl_poll(ctl_fd) {
                let end = msg.iter().position(|&b| b == 0).unwrap_or(msg.len());
                let req = &msg[..end];
                let mut tok = req.split(|&b| b == b' ');
                let Some(cmd) = tok.next() else { continue };
                let Some(sname) = tok.next() else { continue };
                let token = tok.next().unwrap_or(b"");
                let token = core::str::from_utf8(token).unwrap_or("");
                let Some(uid) = auth_token(&tokens, token) else {
                    put_str("[sysmgr] ctl denied: bad token\n");
                    continue;
                };
                if cmd == b"enable"
                    || cmd == b"disable"
                    || cmd == b"start"
                    || cmd == b"stop"
                {
                    let mut found = false;
                    for i in 0..n {
                        if name_eq(&services[i].name, sname) {
                            found = true;
                            let root_only = cmd == b"enable" || cmd == b"disable";
                            if root_only && uid != 0 {
                                put_str("[sysmgr] ctl denied: root required\n");
                                break;
                            }
                            if !root_only && uid != 0 && uid != services[i].owner {
                                put_str("[sysmgr] ctl denied: not service owner\n");
                                break;
                            }
                            match cmd {
                                b"enable" => {
                                    services[i].enabled = true;
                                    stopped[i] = false;
                                    if pids[i] == 0 {
                                        start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
                                    }
                                }
                                b"disable" => {
                                    services[i].enabled = false;
                                    stopped[i] = true;
                                    if pids[i] != 0 {
                                        let _ = unsafe { libc::kill(pids[i] as i32, 15) };
                                    }
                                }
                                b"start" => {
                                    stopped[i] = false;
                                    if pids[i] == 0 && services[i].enabled {
                                        start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
                                    }
                                }
                                _ => {
                                    stopped[i] = true;
                                    if pids[i] != 0 {
                                        let _ = unsafe { libc::kill(pids[i] as i32, 15) };
                                    }
                                }
                            }
                            break;
                        }
                    }
                    if !found {
                        put_str("[sysmgr] unknown service requested: ");
                        put_name(sname);
                        put_str("\n");
                    }
                }
            }
        }
        // 回收退出的服务（非阻塞）。
        let mut status = 0i32;
        let pid = waitpid_nohang(-1, &mut status);
        if pid > 0 {
            for i in 0..n {
                if pids[i] == pid {
                    let name = services[i].name;
                    let code = exit_code(status);
                    let sig = status & 0x7f;
                    services[i].last_exit = code;
                    services[i].last_signal = sig;
                    append_log(&name, &format!("exited code={code} signal={sig}"));
                    let restart = services[i].restart;
                    put_str("[sysmgr] ");
                    put_name(&name);
                    put_str(" exited code=");
                    put_u64(code as u64);
                    // 原始 wait 状态 + 信号号：`exit_code` 只看 status>>8，
                    // 被信号杀死时它也读成 0（现场 "login exited code=0" 曾
                    // 因此被误判成"shell 正常退出"，实际是信号/故障路径）。
                    put_str(" status=");
                    put_u64(status as u64);
                    if sig != 0 && sig != 0x7f {
                        put_str(" sig=");
                        put_u64(sig as u64);
                    }
                    put_str(" restart=");
                    put_str(if restart { "yes" } else { "no" });
                    put_str("\n");
                    if stopped[i] {
                        pids[i] = 0;
                    } else if restart {
                        // 崩溃退避：5s（500 轮）内非零退出连续 3 次则停止
                        // 自动重启，防 tty/驱动类“启动即崩”的重启风暴刷屏。
                        // 正常退出（code==0，如 login 注销）不计数。
                        if code != 0 {
                            let since = loop_count.saturating_sub(crash_loop[i]);
                            crash_count[i] = if since < 500 { crash_count[i] + 1 } else { 1 };
                            crash_loop[i] = loop_count;
                        } else {
                            crash_count[i] = 0;
                        }
                        if crash_count[i] >= 3 {
                            put_str("[sysmgr] ");
                            put_name(&name);
                            put_str(" restart disabled (crash loop)\n");
                            pids[i] = 0;
                        } else {
                            start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
                            services[i].restarts = services[i].restarts.saturating_add(1);
                        }
                    } else {
                        pids[i] = 0;
                    }
                    break;
                }
            }
        }

        // 让出 CPU；每 50ms 一轮（/sys 转发请求需与 devmgr 同等响应粒度）。
        // 曾在单核下用 10ms：每轮 3~4 个系统调用 × ~1ms 唤醒开销 ≈ 单核
        // 30% CPU 被空转的 sysmgr 吃掉（smp1 全系统慢 2.7× 的主因之一）。
        let req = libc::timespec { tv_sec: 0, tv_nsec: 50_000_000 };
        let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
    }
}

// ===== 原生查询 CLI（Phase Q：multicall 子命令，数据源=结构化 ABI） =====
fn cli_out(s: &[u8]) {
    unsafe { libc::write(1, s.as_ptr() as *const libc::c_void, s.len()) };
}
fn cli_num(v: u64) {
    let mut tmp = [0u8; 20];
    let mut i = 20;
    let mut v = v;
    if v == 0 { i = 19; tmp[19] = b'0'; }
    while v > 0 { i -= 1; tmp[i] = b'0' + (v % 10) as u8; v /= 10; }
    cli_out(&tmp[i..]);
}
fn cli_nul(s: &[u8]) {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    cli_out(&s[..end]);
}

fn service_index(name: &str) -> Option<usize> {
    let mut services = [Service::empty(); MAX_SERVICES];
    let n = load_services(&mut services);
    (0..n).find(|&i| buf_string(&services[i].name) == name)
}

fn cli_service_line(name: &str) {
    let mut services = [Service::empty(); MAX_SERVICES];
    let n = load_services(&mut services);
    let Some(i) = (0..n).find(|&i| buf_string(&services[i].name) == name) else {
        cli_out(b"unknown service\n");
        return;
    };
    let svc = &services[i];
    cli_out(b"name="); cli_nul(&svc.name);
    cli_out(b" enabled="); cli_out(if svc.enabled { b"true" } else { b"false" });
    let pid = service_pid_tui(name);
    cli_out(b" state=");
    cli_out(if !svc.enabled {
        b"disabled"
    } else if pid != 0 {
        b"running"
    } else {
        b"stopped"
    });
    cli_out(b" pid="); cli_num(pid as u64);
    cli_out(b" order=");
    match svc.order { Some(v) => cli_num(v as u64), None => cli_out(b"-") }
    cli_out(b" path="); cli_nul(&svc.path);
    cli_out(b"\n");
    if let Ok(status) = std::fs::read_to_string(format!("/sys/{name}")) {
        cli_out(b"/sys/"); cli_out(name.as_bytes()); cli_out(b": ");
        cli_out(status.trim().as_bytes());
        cli_out(b"\n");
    }
}

fn cli_service_toggle(name: &str, enable: bool) -> bool {
    if unsafe { libc::geteuid() } != 0 {
        cli_out(b"permission denied (root required)\n");
        return false;
    }
    if service_index(name).is_none() {
        cli_out(b"unknown service\n");
        return false;
    }
    if let Err(e) = libconfig::write_service(
        libconfig::SERVICE_CONF,
        name,
        "enabled",
        Some(if enable { "true" } else { "false" }),
        false,
    ) {
        cli_out(e.as_bytes());
        cli_out(b"\n");
        return false;
    }
    match tui_ctl(if enable { "enable" } else { "disable" }, name) {
        Ok(()) => {
            cli_out(b"enabled=");
            cli_out(if enable { b"true" } else { b"false" });
            cli_out(b"\n");
            true
        }
        Err(e) => {
            cli_out(e.as_bytes());
            cli_out(b"\n");
            false
        }
    }
}

fn cli_service_ctl(action: &str, name: &str) -> bool {
    let mut services = [Service::empty(); MAX_SERVICES];
    let n = load_services(&mut services);
    let Some(i) = (0..n).find(|&i| buf_string(&services[i].name) == name) else {
        cli_out(b"unknown service\n");
        return false;
    };
    let uid = unsafe { libc::geteuid() };
    if uid != 0 && uid != services[i].owner {
        cli_out(b"permission denied (not service owner)\n");
        return false;
    }
    match tui_ctl(action, name) {
        Ok(()) => true,
        Err(e) => {
            cli_out(e.as_bytes());
            cli_out(b"\n");
            false
        }
    }
}

fn cli_service_logs(name: &str) {
    match std::fs::read_to_string(format!("/State/services/log/{name}")) {
        Ok(text) => cli_out(text.as_bytes()),
        Err(_) => cli_out(b"(no log collected yet)\n"),
    }
}

fn cli_service_order(name: &str, value: &str) {
    if unsafe { libc::geteuid() } != 0 {
        cli_out(b"permission denied (root required)\n");
        return;
    }
    if service_index(name).is_none() {
        cli_out(b"unknown service\n");
        return;
    }
    if value.parse::<u32>().is_err() {
        cli_out(b"order must be an integer\n");
        return;
    }
    match libconfig::write_service(
        libconfig::SERVICE_CONF,
        name,
        "order",
        Some(value),
        false,
    ) {
        Ok(()) => {
            cli_out(b"order "); cli_out(name.as_bytes());
            cli_out(b" = "); cli_out(value.as_bytes()); cli_out(b"\n");
        }
        Err(e) => { cli_out(e.as_bytes()); cli_out(b"\n"); }
    }
}

fn cli_service_cmd(cmd: &str, arg: Option<&str>) {
    let Some(arg) = arg else {
        cli_out(b"usage: sysmgr <start|stop|restart|enable|disable|status|logs|order> <name> [n]\n");
        return;
    };
    if cmd == "order" {
        let Some((name, value)) = arg.split_once(' ') else {
            cli_out(b"usage: sysmgr order <name> <n>\n");
            return;
        };
        cli_service_order(name, value.trim());
        return;
    }
    let name = arg.trim();
    if name.contains(' ') {
        cli_out(b"usage: sysmgr <cmd> <name>\n");
        return;
    }
    match cmd {
        "status" => cli_service_line(name),
        "start" => { if cli_service_ctl("start", name) { cli_out(b"started\n"); } }
        "stop" => { if cli_service_ctl("stop", name) { cli_out(b"stopped\n"); } }
        "restart" => {
            if cli_service_ctl("stop", name) {
                std::thread::sleep(std::time::Duration::from_millis(120));
                if cli_service_ctl("start", name) { cli_out(b"restarted\n"); }
            }
        }
        "enable" => { if cli_service_toggle(name, true) { cli_out(b"enabled\n"); } }
        "disable" => { if cli_service_toggle(name, false) { cli_out(b"disabled\n"); } }
        "logs" => cli_service_logs(name),
        _ => cli_out(b"unknown service command\n"),
    }
}

fn print_help() {
    if libtui::i18n::english() {
        println!(
            "FormaOS System Manager — service manager and /sys backend
\n\
Usage:
  sysmgr                         open the service TUI
  sysmgr services                list services (enabled/order/state/pid)
  sysmgr status <name>           service state + raw /sys/<name> line
  sysmgr start|stop|restart <name>
  sysmgr enable|disable <name>   write service.conf + notify sysmgr (root)
  sysmgr order <name> <n>        set boot order (root)
  sysmgr logs <name>             read /State/services/log/<name>
\n\
TUI keys:
  Up/Down        move
  Space/Enter    enter the selected operation item
  Left/Right     switch a toggle/choice value
  Enter          execute an action item
  Esc            leave the item/page; does NOT exit on the main page
  /              search services
  ?              help
  Ctrl-C         exit (asks before discarding unsaved changes)
  q              ignored
\n\
Semantics:
  - enabled/order changes are staged. Only the detail-page Save item writes
    service.conf and notifies sysmgr.
  - start/stop/restart are runtime actions and apply immediately via svc:ctl.
  - service table order is boot order; on-demand rows show ondemand.
  - /sys is served by this daemon: /sys readdir lists services and
    /sys/<name> returns pid/last-exit/restart state.
\n\
Files:
  /Config/system/service.conf
  /State/services/log/<name>
  /sys/<name>"
        );
        return;
    }
    println!(
        "FormaOS sysmgr — system service manager (/sys backend)
\n\
Usage:
  sysmgr                         open the service TUI (interactive)
  sysmgr services [--json]       list services, enabled/order/state/pid
  sysmgr status <name>           service state + raw /sys/<name> line
  sysmgr start|stop|restart <name>
  sysmgr enable|disable <name>   write service.conf + notify sysmgr (root)
  sysmgr order <name> <n>        set boot order (root)
  sysmgr logs <name>             read /State/services/log/<name>
\n\
TUI keys:
  Up/Down            move
  Space/Enter        enter the selected operation item
  Left/Right         switch a toggle/choice value
  Enter              execute an action item
  Esc                leave the item/page; does NOT exit on the main page
  /                  search services
  ?                  help
  Ctrl-C             exit (asks before discarding unsaved changes)
  q                  ignored
\n\
Semantics:
  - enabled/order changes are staged; only the detail-page 保存 item writes
    service.conf and notifies sysmgr.
  - start/stop/restart are runtime actions and apply immediately via svc:ctl.
  - service table order is the boot order; on-demand services are marked
    ondemand and stopped services are marked disabled.
  - /sys is served by this same daemon: /sys readdir lists service names,
    /sys/<name> returns pid/last-exit/restart state.
\n\
Files:
  /Config/system/service.conf
  /State/services/log/<name>
  /sys/<name>"
    );
}

fn cli_main(cmd: &str, arg: Option<&str>) {
    if matches!(
        cmd,
        "start" | "stop" | "restart" | "enable" | "disable" | "logs" | "order"
    ) {
        cli_service_cmd(cmd, arg);
        return;
    }
    if cmd == "status" {
        if let Some(a) = arg {
            if a.trim().parse::<u32>().is_err() {
                cli_service_cmd("status", Some(a));
                return;
            }
        }
    }
    match cmd {
        "meminfo" => {
            if let Some(k) = kstat() {
                cli_out(b"MemTotal:   "); cli_num(k[0]); cli_out(b" kB\n");
                cli_out(b"MemFree:    "); cli_num(k[1]); cli_out(b" kB\n");
                cli_out(b"MemUsed:    "); cli_num(k[0].saturating_sub(k[1])); cli_out(b" kB\n");
            } else { cli_out(b"kstat failed\n"); }
        }
        "stat" => {
            if let Some(k) = kstat() {
                cli_out(b"cpu  "); cli_num(k[2]); cli_out(b" 0 0 0 0 0 0\n");
                cli_out(b"ctxt "); cli_num(k[3]); cli_out(b"\n");
            } else { cli_out(b"kstat failed\n"); }
        }
        "uptime" => {
            if let Some(k) = kstat() { cli_num(k[4]); cli_out(b" s\n"); }
        }
        "rtc" => {
            let mut buf = [0u8; 20];
            if unsafe { libsystem::api::rtc_read(buf.as_mut_ptr(), 20) } >= 0 {
                cli_out(&buf);
            } else { cli_out(b"rtc read failed\n"); }
        }
        "version" => cli_out(b"FormaOS version 0.1.0 (x86_64-Rust) #1 SMP\n"),
        "roster" => {
            let mut entries = [[0u8; 128]; 32];
            let flat = unsafe { core::mem::transmute::<&mut [[u8; 128]; 32], &mut [u8; 32 * 128]>(&mut entries) };
            let n = unsafe { libsystem::api::ns_list_ex(flat.as_mut_ptr(), 32 * 128) };
            for e in entries.iter_mut().take((n as usize).min(32)) {
                cli_nul(&e[abi::ipc::NS_LEX_NAME..abi::ipc::NS_LEX_NAME + 64]);
                cli_out(b" kind="); cli_num(u32::from_le_bytes(e[64..68].try_into().unwrap()) as u64);
                cli_out(b" port="); cli_num(u32::from_le_bytes(e[68..72].try_into().unwrap()) as u64);
                cli_out(b"\n");
            }
        }
        "ps" => {
            let mut entries = [[0u8; 28]; 64];
            let n = getprocs(&mut entries);
            for e in &entries[..n] {
                let pid = u32::from_le_bytes(e[0..4].try_into().unwrap());
                let ppid = u32::from_le_bytes(e[4..8].try_into().unwrap());
                cli_num(pid as u64); cli_out(b" ");
                cli_num(ppid as u64); cli_out(b" ");
                cli_num(e[8] as u64); cli_out(b" ");
                cli_nul(&e[12..28]); cli_out(b"\n");
            }
        }
        "services" | "list" => {
            let mut services = [Service::empty(); MAX_SERVICES];
            let n = load_services(&mut services);
            let mut boot = [0usize; MAX_SERVICES];
            let mut disabled = [0usize; MAX_SERVICES];
            let (boot_n, disabled_n) = boot_order(&services[..n], &mut boot, &mut disabled);
            cli_out(b"boot=");
            for (k, &i) in boot[..boot_n].iter().enumerate() {
                if k > 0 { cli_out(b","); }
                cli_nul(&services[i].name);
            }
            cli_out(b"\n");
            if disabled_n > 0 {
                cli_out(b"disabled=");
                for (k, &i) in disabled[..disabled_n].iter().enumerate() {
                    if k > 0 { cli_out(b","); }
                    cli_nul(&services[i].name);
                }
                cli_out(b"\n");
            }
            for svc in &services[..n] {
                cli_nul(&svc.name);
                cli_out(b" enabled=");
                cli_out(if svc.enabled { b"true" } else { b"false" });
                cli_out(b" order=");
                match svc.order {
                    Some(order) => cli_num(order as u64),
                    None => cli_out(b"-"),
                }
                cli_out(b" path="); cli_nul(&svc.path);
                cli_out(b"\n");
            }
        }
        "status" | "cwd" | "env" => {
            let Some(a) = arg else { cli_out(b"usage: sysmgr <cmd> <pid>\n"); return; };
            let mut pid: u32 = 0;
            for b in a.bytes() { if b.is_ascii_digit() { pid = pid * 10 + (b - b'0') as u32; } }
            if cmd == "env" {
                let mut e = [0u8; 512];
                let n = unsafe { libsystem::api::proc_env(pid, e.as_mut_ptr(), 512) };
                if n >= 0 { cli_out(&e[..n as usize]); cli_out(b"\n"); } else { cli_out(b"failed\n"); }
                return;
            }
            let mut rec = [0u8; 184];
            if unsafe { libsystem::api::proc_info(pid, rec.as_mut_ptr()) } < 0 {
                cli_out(b"no such process\n");
                return;
            }
            if cmd == "cwd" {
                cli_nul(&rec[60..184]); cli_out(b"\n");
                return;
            }
            cli_out(b"Name: "); cli_nul(&rec[..32]); cli_out(b"\n");
            cli_out(b"State: "); cli_out(state_str(rec[32]).as_bytes()); cli_out(b"\n");
            cli_out(b"PPid: "); cli_num(u32::from_le_bytes(rec[36..40].try_into().unwrap()) as u64); cli_out(b"\n");
            cli_out(b"Threads: "); cli_num(u32::from_le_bytes(rec[52..56].try_into().unwrap()) as u64); cli_out(b"\n");
            cli_out(b"Cwd: "); cli_nul(&rec[60..184]); cli_out(b"\n");
        }
        _ => cli_out(b"usage: sysmgr <meminfo|stat|uptime|rtc|version|roster|ps|services|status|cwd|env> [pid]\n"),
    }
}

// ===== /proc 数据面（Phase P：内核 procfs 迁入；数据源=结构化 ABI） =====
const PROC_ENTRIES: [&[u8]; 10] = [b"meminfo", b"cpuinfo", b"process", b"uptime", b"rtc",
    b"version", b"cmdline", b"mounts", b"loadavg", b"stat"];

fn pw(out: &mut [u8], len: &mut usize, s: &[u8]) {
    let n = s.len().min(out.len().saturating_sub(*len));
    out[*len..*len + n].copy_from_slice(&s[..n]);
    *len += n;
}
fn pw_u64(out: &mut [u8], len: &mut usize, v: u64) {
    let mut tmp = [0u8; 20];
    let mut i = 20;
    let mut v = v;
    if v == 0 { i = 19; tmp[19] = b'0'; }
    while v > 0 { i -= 1; tmp[i] = b'0' + (v % 10) as u8; v /= 10; }
    pw(out, len, &tmp[i..]);
}
fn pw_u32(out: &mut [u8], len: &mut usize, v: u32) { pw_u64(out, len, v as u64) }
fn pw_nul_str(out: &mut [u8], len: &mut usize, s: &[u8]) {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    pw(out, len, &s[..end]);
}

fn kstat() -> Option<[u64; 5]> {
    let mut rec = [0u8; 40];
    if unsafe { libsystem::api::kstat(rec.as_mut_ptr()) } < 0 {
        return None;
    }
    let mut v = [0u64; 5];
    for i in 0..5 {
        v[i] = u64::from_le_bytes(rec[i * 8..i * 8 + 8].try_into().unwrap());
    }
    Some(v)
}

fn getprocs(entries: &mut [[u8; 28]; 64]) -> usize {
    let flat = unsafe { core::mem::transmute::<&mut [[u8; 28]; 64], &mut [u8; 64 * 28]>(entries) };
    let n = unsafe { libsystem::api::getprocs(flat.as_mut_ptr(), 64) };
    if n < 0 { 0 } else { n as usize }
}

fn state_str(s: u8) -> &'static str {
    match s { 1 => "R (running)", 2 => "S (sleeping)", 3 => "Z (zombie)", 4 => "X (exiting)", 5 => "T (stopped)", _ => "? (unknown)" }
}

fn proc_cpu_info(out: &mut [u8], len: &mut usize) {
    unsafe {
        let r = core::arch::x86_64::__cpuid_count(0, 0);
        let mut vendor = [0u8; 12];
        vendor[0..4].copy_from_slice(&r.ebx.to_le_bytes());
        vendor[4..8].copy_from_slice(&r.edx.to_le_bytes());
        vendor[8..12].copy_from_slice(&r.ecx.to_le_bytes());
        pw(out, len, b"vendor_id\t: ");
        pw(out, len, &vendor);
        pw(out, len, b"\n");
        let f = core::arch::x86_64::__cpuid_count(1, 0);
        pw(out, len, b"flags\t\t:");
        if f.edx & (1 << 4) != 0 { pw(out, len, b" tsc"); }
        if f.edx & (1 << 23) != 0 { pw(out, len, b" mmx"); }
        if f.edx & (1 << 25) != 0 { pw(out, len, b" sse"); }
        if f.edx & (1 << 26) != 0 { pw(out, len, b" sse2"); }
        if f.ecx & (1 << 0) != 0 { pw(out, len, b" sse3"); }
        if f.ecx & (1 << 28) != 0 { pw(out, len, b" avx"); }
        pw(out, len, b"\n");
    }
}

/// 生成 /proc/<rel> 内容（rel 为挂载点内相对路径；空 = 目录本身）。
fn proc_gen(rel: &[u8], out: &mut [u8]) -> usize {
    let mut len = 0usize;
    if rel.is_empty() {
        return 0;
    }
    // per-pid：<pid>/status|environ|cwd
    if let Some(slash) = rel.iter().position(|&b| b == b'/') {
        let (pidb, file) = (&rel[..slash], &rel[slash + 1..]);
        let pid = {
            let mut v: u32 = 0;
            for &b in pidb { if b.is_ascii_digit() { v = v * 10 + (b - b'0') as u32; } else { return 0; } }
            v
        };
        let mut rec = [0u8; 184];
        if unsafe { libsystem::api::proc_info(pid, rec.as_mut_ptr()) } < 0 {
            return 0;
        }
        match file {
            b"environ" => {
                let mut e = [0u8; 512];
                let n = unsafe { libsystem::api::proc_env(pid, e.as_mut_ptr(), 512) };
                if n > 0 { pw(out, &mut len, &e[..n as usize]); }
                pw(out, &mut len, b"\n");
            }
            b"cwd" => {
                pw_nul_str(out, &mut len, &rec[60..184]);
                pw(out, &mut len, b"\n");
            }
            _ => {
                // status：与旧内核 procfs 字段一致
                pw(out, &mut len, b"Name:\t"); pw_nul_str(out, &mut len, &rec[..32]); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"State:\t"); pw(out, &mut len, state_str(rec[32]).as_bytes()); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"Pid:\t"); pw_u32(out, &mut len, pid); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"PPid:\t"); pw_u32(out, &mut len, u32::from_le_bytes(rec[36..40].try_into().unwrap())); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"Pgid:\t"); pw_u32(out, &mut len, u32::from_le_bytes(rec[40..44].try_into().unwrap())); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"Sid:\t"); pw_u32(out, &mut len, u32::from_le_bytes(rec[44..48].try_into().unwrap())); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"Tty:\t"); pw_u32(out, &mut len, u32::from_le_bytes(rec[48..52].try_into().unwrap())); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"Threads:\t"); pw_u32(out, &mut len, u32::from_le_bytes(rec[52..56].try_into().unwrap())); pw(out, &mut len, b"\n");
                pw(out, &mut len, b"Priority:\t"); pw_u32(out, &mut len, u32::from_le_bytes(rec[56..60].try_into().unwrap())); pw(out, &mut len, b"\n");
            }
        }
        return len;
    }
    match rel {
        b"meminfo" => {
            if let Some(k) = kstat() {
                pw(out, &mut len, b"MemTotal:   "); pw_u64(out, &mut len, k[0]); pw(out, &mut len, b" kB\n");
                pw(out, &mut len, b"MemFree:    "); pw_u64(out, &mut len, k[1]); pw(out, &mut len, b" kB\n");
                pw(out, &mut len, b"MemUsed:    "); pw_u64(out, &mut len, k[0].saturating_sub(k[1])); pw(out, &mut len, b" kB\n");
            }
        }
        b"cpuinfo" => proc_cpu_info(out, &mut len),
        b"process" => {
            // 表头不可省：ps/测试都按 "PID PPID STATE NAME" 认表（内核侧
            // procfs::gen_process 同款）。迁移到本服务时表头漏了，ps 只剩
            // 数据行，stress 用例稳定失败。
            pw(out, &mut len, b"  PID  PPID  STATE  NAME\n");
            let mut entries = [[0u8; 28]; 64];
            let n = getprocs(&mut entries);
            for e in &entries[..n] {
                let pid = u32::from_le_bytes(e[0..4].try_into().unwrap());
                let ppid = u32::from_le_bytes(e[4..8].try_into().unwrap());
                pw_u32(out, &mut len, pid); pw(out, &mut len, b" ");
                pw_u32(out, &mut len, ppid); pw(out, &mut len, b" ");
                pw_u32(out, &mut len, e[8] as u32); pw(out, &mut len, b" ");
                pw_nul_str(out, &mut len, &e[12..28]); pw(out, &mut len, b"\n");
            }
        }
        b"uptime" => {
            if let Some(k) = kstat() {
                pw_u64(out, &mut len, k[4]); pw(out, &mut len, b" 0.00\n");
            }
        }
        b"rtc" => {
            let mut buf = [0u8; 20];
            if unsafe { libsystem::api::rtc_read(buf.as_mut_ptr(), 20) } >= 0 {
                pw(out, &mut len, &buf);
            }
        }
        b"version" => pw(out, &mut len, b"FormaOS version 0.1.0 (x86_64-Rust) #1 SMP\n"),
        b"cmdline" => pw(out, &mut len, b"root=/dev/ahci0 rw\n"),
        b"mounts" => pw(out, &mut len, b"rootfs / redoxfs rw 0 0\n"),
        b"loadavg" => {
            let mut entries = [[0u8; 28]; 64];
            let n = getprocs(&mut entries);
            let run = entries[..n].iter().filter(|e| e[8] == 1).count();
            pw(out, &mut len, b"0.00 0.00 0.00 ");
            pw_u64(out, &mut len, run as u64); pw(out, &mut len, b"/");
            pw_u64(out, &mut len, n as u64); pw(out, &mut len, b"\n");
        }
        b"stat" => {
            if let Some(k) = kstat() {
                pw(out, &mut len, b"cpu  ");
                pw_u64(out, &mut len, k[2]); pw(out, &mut len, b" 0 0 0 0 0 0\n");
                pw(out, &mut len, b"ctxt ");
                pw_u64(out, &mut len, k[3]); pw(out, &mut len, b"\n");
            }
        }
        b"roster" => {
            let mut entries = [[0u8; 128]; 32];
            let flat = unsafe { core::mem::transmute::<&mut [[u8; 128]; 32], &mut [u8; 32 * 128]>(&mut entries) };
            let n = unsafe { libsystem::api::ns_list_ex(flat.as_mut_ptr(), 32 * 128) };
            for e in entries.iter_mut().take((n as usize).min(32)) {
                pw_nul_str(out, &mut len, &e[abi::ipc::NS_LEX_NAME..abi::ipc::NS_LEX_NAME + 64]);
                pw(out, &mut len, b" kind=");
                pw_u32(out, &mut len, u32::from_le_bytes(e[abi::ipc::NS_LEX_KIND..abi::ipc::NS_LEX_KIND + 4].try_into().unwrap()));
                pw(out, &mut len, b" port=");
                pw_u32(out, &mut len, u32::from_le_bytes(e[abi::ipc::NS_LEX_PORT..abi::ipc::NS_LEX_PORT + 4].try_into().unwrap()));
                pw(out, &mut len, b" meta=");
                pw_u32(out, &mut len, u32::from_le_bytes(e[abi::ipc::NS_LEX_META_LEN..abi::ipc::NS_LEX_META_LEN + 4].try_into().unwrap()));
                pw(out, &mut len, b"\n");
            }
        }
        _ => {}
    }
    len
}

/// /proc 路径存在性（op1/op6 用）。
fn proc_exists(rel: &[u8]) -> bool {
    if rel.is_empty() { return true; }
    if let Some(slash) = rel.iter().position(|&b| b == b'/') {
        let pidb = &rel[..slash];
        let mut pid: u32 = 0;
        for &b in pidb { if b.is_ascii_digit() { pid = pid * 10 + (b - b'0') as u32; } else { return false; } }
        if pid == 0 { return false; }
        let mut rec = [0u8; 184];
        let f = &rel[slash + 1..];
        return unsafe { libsystem::api::proc_info(pid, rec.as_mut_ptr()) } >= 0
            && (f == b"status" || f == b"environ" || f == b"cwd");
    }
    PROC_ENTRIES.iter().any(|e| *e == rel)
}

/// 生成一条 /proc 转发响应（Phase P）。
fn proc_serve(corr: u64, what: u32, op: u8, rel: &[u8], off: u64, is_root: bool) -> ([u8; 192], usize) {
    let is_dir = is_root || (!rel.is_empty() && !rel.contains(&b'/') && rel.iter().all(|b| b.is_ascii_digit()));
    match op {
        1 => io_rsp_frame(corr, what, if proc_exists(rel) || is_dir { 0 } else { 1 }, 0, is_dir, b""),
        4 => { // readdir：顶层 = ENTRIES + pid 目录
            let mut list = [0u8; IO_DATA_MAX];
            let mut n2 = 0usize;
            if is_root {
                for e in PROC_ENTRIES {
                    if n2 + e.len() + 1 > IO_DATA_MAX { break; }
                    list[n2..n2 + e.len()].copy_from_slice(e);
                    n2 += e.len();
                    list[n2] = b'\n';
                    n2 += 1;
                }
                let mut entries = [[0u8; 28]; 64];
                let n = getprocs(&mut entries);
                for e in &entries[..n] {
                    let pid = u32::from_le_bytes(e[0..4].try_into().unwrap());
                    let mut tmp = [0u8; 12];
                    let mut i = 12;
                    let mut v = pid;
                    if v == 0 { i = 11; tmp[11] = b'0'; }
                    while v > 0 { i -= 1; tmp[i] = b'0' + (v % 10) as u8; v /= 10; }
                    if n2 + (12 - i) + 2 > IO_DATA_MAX { break; }
                    list[n2..n2 + (12 - i)].copy_from_slice(&tmp[i..]);
                    n2 += 12 - i;
                    list[n2] = b'\n';
                    n2 += 1;
                }
            }
            io_rsp_frame(corr, what, 0, n2 as u64, true, &list[..n2])
        }
        2 | 3 => {
            if is_root {
                if op == 3 {
                    io_rsp_frame(corr, what, 5, 0, true, b"") // read dir -> EISDIR
                } else {
                    io_rsp_frame(corr, what, 0, 0, true, b"")
                }
            } else {
                // stat 上报 size=0（Linux /proc 惯例）——不生成内容，消掉
                // std 读循环里 metadata 触发的多余整文生成。
                if op == 2 {
                    io_rsp_frame(corr, what, 0, 0, false, b"")
                } else {
                    // 按偏移返回**剩余**内容。此前 "off>0 一律 EOF" 的一次性
                    // 语义会被短读打死：std 的 read_to_end 首次只探 32 字节
                    // （PROBE_SIZE），第二次读 off=32 就拿到 EOF —— ps 输出因此
                    // 稳定截断在 "0 0 1 i"（shell/stress 用例实证）。
                    let mut content = [0u8; 1024];
                    let ln = proc_gen(rel, &mut content);
                    let start = core::cmp::min(off as usize, ln);
                    io_rsp_frame(corr, what, 0, (ln - start) as u64, false, &content[start..ln])
                }
            }
        }
        6 => io_rsp_frame(corr, what, if proc_exists(rel) || is_dir { 0 } else { 1 }, 0, is_dir, b""),
        5 => io_rsp_frame(corr, what, 0, 0, true, b""),
        _ => io_rsp_frame(corr, what, 4, 0, false, b""),
    }
}
