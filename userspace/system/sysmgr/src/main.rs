#![feature(restricted_std)]


// ===== SysMgr：系统服务管理器（sysfs 的服务化） =====
//
// 职责：管理所有用户态服务的生命周期、依赖关系和故障恢复。
// 取代传统 sysfs 的"以文件系统接口管理服务"：服务是进程，由 SysMgr
// 直接 fork/exec/waitpid/重启，不暴露任何 sysfs 挂载点。
//
// 服务定义来自配置文件 /System/etc/services.conf（声明式，改配置即增删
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
// 设备服务（驱动）由 DriverMgr 管理；本服务只负责用户态服务进程。
// 架构位置：init（PID 1）启动本服务；本服务启动 login/tty 等。
// 崩溃检测（看门狗）在 init 内：init 按进程名查询本服务及其子服务，
// 用内核调度统计（sys_schedstat=349）监测运行时间推进，僵死则 SIGKILL；
// 由本服务的 waitpid 循环捕获退出并按策略重启。
use libc;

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

// ===== DSM 控制通道（服务间共享内存，P4 按需启动） =====
// sysmgr 创建 "sysmgr-ctl" 共享对象（1 页 SPSC 环形），drivermgr 按名
// attach 后写入 "start <name>" 请求；sysmgr 轮询消费。布局与内核 kbdchan
// 一致：head/tail/cap 在帧头，buf 在偏移 16。
fn dsm_shm_create(name: &[u8], pages: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_shm_create(name.as_ptr() as *const libc::c_char, pages) }
}
fn dsm_shm_attach(shm: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_dsm_attach(shm) }
}
fn svc_register(which: u64, shm: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_svc_register(which, shm) }
}

const CTL_BUF_SIZE: usize = 256;
const CTL_HEADER: usize = 16;
const CTL_SLOT: usize = 256;
const CTL_RING: usize = (4096 - CTL_HEADER) / CTL_SLOT;

/// 读取控制通道下一条请求。返回 Some(消息字节) 或 None（无新消息）。
/// 存量修复:单槽消费 → 与 devmgr ctl_push 配套的环形消费(tail 推进)。
fn ctl_poll(ptr: *mut u8, _last_head: &mut u32) -> Option<[u8; 256]> {
    unsafe {
        let head = core::ptr::read_volatile(ptr as *const u32);
        let tail = core::ptr::read_volatile(ptr.add(4) as *const u32);
        if tail == head {
            return None;
        }
        let slot = ptr.add(CTL_HEADER + (tail as usize % CTL_RING) * CTL_SLOT);
        let mut msg = [0u8; CTL_BUF_SIZE];
        core::ptr::copy_nonoverlapping(slot, msg.as_mut_ptr(), CTL_BUF_SIZE);
        core::ptr::write_volatile(ptr.add(4) as *mut u32, tail.wrapping_add(1));
        *_last_head = tail;
        Some(msg)
    }
}

// ===== 服务表（配置文件驱动） =====

const MAX_SERVICES: usize = 16;
const CONF_PATH: &[u8] = b"/System/etc/services.conf\0";

#[derive(Clone, Copy)]
struct Service {
    name: [u8; 32],
    path: [u8; 128],
    restart: bool,
    /// 本服务 stdin 接自该服务 stdout（空 = 不重定向）。
    pipefrom: [u8; 32],
    /// 按需绑定设备类（空 = 随 sysmgr 启动）。非空时由 drivermgr
    /// 发现该类设备后经控制通道请求启动（DSM -> SysMgr 按需拉起）。
    bindclass: [u8; 16],
    /// 启动参数 argv[1]（空 = 不传参）。
    args: [u8; 64],
    /// 服务身份（DAC）：0 = 保持 root。child 在 exec 前降权。
    uid: u32,
    gid: u16,
    /// 启动门（解耦机制）：非空 = fork 前轮询等待该路径出现。
    /// 依赖声明在 services.conf（`after <路径>`），本服务不知道
    /// 路径的含义（例：init 写 /State/.bootready 表示 fixup 完成）。
    after: [u8; 64],
}

impl Service {
    fn empty() -> Self {
        Service { name: [0; 32], path: [0; 128], restart: false, pipefrom: [0; 32], bindclass: [0; 16], args: [0; 64], uid: 0, gid: 0, after: [0; 64] }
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
        put_str("[sysmgr] WARN cannot open services.conf\n");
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
            } else if tok == b"after" {
                // 启动门:`after <路径>` — fork 前轮询等待该路径出现
                // (start_service 内实现,60s 超时 fail-open)。
                if let Some(v) = fields.next() {
                    svc.after[..v.len().min(63)].copy_from_slice(&v[..v.len().min(63)]);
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

// ===== 输出 =====

fn put_str(s: &str) {
    let _ = unsafe { libc::write(1 as i32, s.as_bytes().as_ptr() as *const libc::c_void, s.as_bytes().len() as usize) };
}
fn put_u64(v: u64) {
    if v == 0 {
        put_str("0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut n = v;
    let mut i = 19;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i -= 1;
    }
    let _ = unsafe { libc::write(1 as i32, (&buf[i + 1..]).as_ptr() as *const libc::c_void, (&buf[i + 1..]).len() as usize) };
}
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
    put_str("[sysmgr] waiting for ");
    put_str(core::str::from_utf8(&svc.after[..svc.after.iter().position(|&c| c == 0).unwrap_or(0)]).unwrap_or("?"));
    put_str("\n");
    for _ in 0..600 {
        if unsafe { libc::access(svc.after.as_ptr() as *const libc::c_char, libc::F_OK) } == 0 {
            return;
        }
        let req = libc::timespec { tv_sec: 0, tv_nsec: 100_000_000 };
        let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
    }
    put_str("[sysmgr] WARN after-gate timeout, starting anyway\n");
}

fn start_service(index: usize, services: &[Service], pids: &mut [i64; MAX_SERVICES], pipe_r: &[i32; MAX_SERVICES], pipe_w: &[i32; MAX_SERVICES]) {
    let svc = &services[index];
    wait_after_gate(svc);
    let pid = fork();
    if pid == 0 {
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
        put_str("[sysmgr] started ");
        put_name(&svc.name);
        put_str(" pid=");
        put_u64(pid as u64);
        put_str("\n");
    } else {
        put_str("[sysmgr] fork failed for ");
        put_name(&svc.name);
        put_str("\n");
    }
}

fn exit_code(status: i32) -> i32 {
    (status >> 8) & 0xff
}

// ===== /sys io 服务：响应内核 VFS 转发（POSIX 兼容层） =====
// 程序 open/read/stat/readdir /sys/* 时，内核经 sysmgr-io 共享通道把请求
// 转发到本服务。协议与内核 service_fs.rs 一致（同 devmgr-io 布局）。
const IO_HEADER: usize = 16;
const IO_SLOT: usize = 256;
const IO_RING: usize = (4096 - IO_HEADER) / IO_SLOT;
const IO_DATA_MAX: usize = 80;

fn io_rsp(slot: *mut u8, err: i32, size: u64, is_dir: bool, data: &[u8]) {
    // DAC 语义：目录 0755、服务节点 0666（与 devmgr 一致；0444 会在
    // 登录用户降权后挡住 /sys 节点读写）。
    let mode: u16 = if is_dir { 0o755 } else { 0o666 };
    unsafe {
        core::ptr::write_volatile(slot.add(139) as *mut i32, err);
        core::ptr::write_volatile(slot.add(143) as *mut u64, size);
        core::ptr::write_volatile(slot.add(151) as *mut u32, is_dir as u32);
        core::ptr::write_volatile(slot.add(155) as *mut u16, mode);
        core::ptr::write_volatile(slot.add(157) as *mut u64, 0);
        core::ptr::write_volatile(slot.add(165) as *mut u64, 0);
        let n = data.len().min(IO_DATA_MAX);
        if n > 0 {
            core::ptr::copy_nonoverlapping(data.as_ptr(), slot.add(175), n);
        }
        core::ptr::write_volatile(slot.add(173) as *mut u16, n as u16);
    }
}

/// 服务条目内容：`pid=N restart=Y\n`（未启动 pid=0）。
fn service_line(svc: &Service, pid: i64, out: &mut [u8; 80]) -> usize {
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
    at = put(out, at, b"\n");
    at
}

/// 处理 /sys 转发请求。
fn io_serve(ptr: *mut u8, services: &[Service], pids: &[i64; MAX_SERVICES]) {
    unsafe {
        let head = core::ptr::read_volatile(ptr as *const u32);
        let tail = core::ptr::read_volatile(ptr.add(4) as *const u32);
        if tail == head {
            return;
        }
        let slot = ptr.add(IO_HEADER + (tail as usize % IO_RING) * IO_SLOT);
        let op = *slot.add(0);
        let mut plen = 0usize;
        while plen < 128 && *slot.add(1 + plen) != 0 {
            plen += 1;
        }
        let path = core::slice::from_raw_parts(slot.add(1), plen);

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
        match op {
            1 => { // exists
                let ok = if name.is_none() {
                    path == b"/sys"
                } else {
                    idx < services.len()
                };
                io_rsp(slot, if ok { 0 } else { 1 }, 0, false, b"");
            }
            2 | 3 => { // stat / read
                if path == b"/sys" {
                    if op == 3 {
                        io_rsp(slot, 5, 0, true, b""); // read dir -> EISDIR
                    } else {
                        io_rsp(slot, 0, 0, true, b"");
                    }
                } else if idx < services.len() {
                    let mut line = [0u8; 80];
                    let ln = service_line(&services[idx], pids[idx], &mut line);
                    io_rsp(slot, 0, ln as u64, false, &line[..ln]);
                } else {
                    io_rsp(slot, 1, 0, false, b""); // 服务不存在 -> ENOENT（与 devmgr 一致）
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
                    io_rsp(slot, 0, n2 as u64, true, &list[..n2]);
                } else {
                    io_rsp(slot, 4, 0, false, b"");
                }
            }
            6 => { // open：exists + is_dir 合并（open 内单次 rpc，避免多调用点互踩）
                if path == b"/sys" {
                    io_rsp(slot, 0, 0, true, b"");
                } else if idx < services.len() {
                    io_rsp(slot, 0, 0, false, b"");
                } else {
                    io_rsp(slot, 1, 0, false, b""); // 服务不存在 -> ENOENT（与 devmgr 一致）
                }
            }
            5 => { // is_dir
                io_rsp(slot, 0, 0, path == b"/sys", b"");
            }            _ => io_rsp(slot, 4, 0, false, b""), // EINVAL
        }
        core::ptr::write_volatile(ptr.add(4) as *mut u32, tail.wrapping_add(1));
        core::ptr::write_volatile(ptr.add(8) as *mut u32, tail.wrapping_add(1));
    }
}

/// 启动遥测:CLOCK_MONOTONIC 毫秒(与 init/login 同一时钟)。
fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts as *mut libc::timespec) };
    (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

fn main() {
    put_str("[sysmgr] FormaOS service manager t=");
    put_u64(now_ms());
    put_str("ms\n");

    let mut services = [Service::empty(); MAX_SERVICES];
    let n = load_services(&mut services);
    put_str("[sysmgr] loaded ");
    put_u64(n as u64);
    put_str(" services\n");
    // 服务清单明细从配置可见;仅输出汇总,避免串口刷屏。
    let _ = &services[..n];

    // 预建生产者管道（配置顺序保证生产者先于消费者启动）。
    let mut pipe_r = [-1i32; MAX_SERVICES];
    let mut pipe_w = [-1i32; MAX_SERVICES];
    build_pipes(&services[..n], &mut pipe_r, &mut pipe_w);

    // 控制通道：创建共享对象供 drivermgr 提交按需启动请求。
    let ctl_ptr: *mut u8 = {
        let shm = dsm_shm_create(b"sysmgr-ctl\0", 1);
        if shm <= 0 {
            put_str("[sysmgr] ctl shm create failed err=");
            put_u64((-shm) as u64);
            put_str("\n");
            core::ptr::null_mut()
        } else {
            // 句柄显式上报内核（固定槽位 2，不按名查找）。
            let r = svc_register(2, shm as u64);
            if r < 0 {
                put_str("[sysmgr] ctl svc_register failed err=");
                put_u64((-r) as u64);
                put_str("\n");
            }
            let va = dsm_shm_attach(shm as u64);
            if va <= 0 {
                put_str("[sysmgr] ctl shm attach failed err=");
                put_u64((-va) as u64);
                put_str("\n");
                core::ptr::null_mut()
            } else {
                unsafe {
                    // 初始化：cap 固定
                    core::ptr::write_volatile((va as *mut u8).add(8) as *mut u32, CTL_BUF_SIZE as u32);
                }
                put_str("[sysmgr] ctl channel ready\n");
                va as *mut u8
            }
        }
    };
    let mut ctl_last_head: u32 = 0;

    // /sys io 通道：创建 sysmgr-io 共享对象，内核 VFS 转发 /sys 访问到此。
    let io_ptr: *mut u8 = {
        let shm = dsm_shm_create(b"sysmgr-io\0", 1);
        if shm <= 0 {
            put_str("[sysmgr] io shm create failed err=");
            put_u64((-shm) as u64);
            put_str("\n");
            core::ptr::null_mut()
        } else {
            // 句柄显式上报内核（固定槽位 1，不按名查找）。
            let r = svc_register(1, shm as u64);
            if r < 0 {
                put_str("[sysmgr] io svc_register failed err=");
                put_u64((-r) as u64);
                put_str("\n");
            }
            let va = dsm_shm_attach(shm as u64);
            if va <= 0 {
                put_str("[sysmgr] io shm attach failed err=");
                put_u64((-va) as u64);
                put_str("\n");
                core::ptr::null_mut()
            } else {
                put_str("[sysmgr] io channel ready\n");
                va as *mut u8
            }
        }
    };

    let mut pids = [0i64; MAX_SERVICES];
    for i in 0..n {
        // 按需服务（bindclass 非空）不预启动：等 drivermgr 请求。
        if services[i].is_ondemand() {
            put_str("[sysmgr] on-demand ");
            put_name(&services[i].name);
            put_str(" (bind ");
            put_name(&services[i].bindclass);
            put_str(")\n");
            continue;
        }
        start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
    }
    put_str("[sysmgr] all services forked t=");
    put_u64(now_ms());
    put_str("ms\n");

    // 崩溃退避状态：crash_loop[i] = 上次崩溃时的主循环轮数（每轮 ~10ms）。
    let mut loop_count: u64 = 0;
    let mut crash_count: [u32; 16] = [0; 16];
    let mut crash_loop: [u64; 16] = [0; 16];

    loop {
        loop_count = loop_count.wrapping_add(1);
        // /sys 转发：响应内核 VFS 对 /sys/* 的访问。
        if !io_ptr.is_null() {
            io_serve(io_ptr, &services[..n], &pids);
        }
        // 消费控制通道请求：drivermgr 请求按需启动驱动服务。
        if !ctl_ptr.is_null() {
            if let Some(msg) = ctl_poll(ctl_ptr, &mut ctl_last_head) {                let end = msg.iter().position(|&b| b == 0).unwrap_or(msg.len());
                let req = &msg[..end];
                let mut tok = req.split(|&b| b == b' ');
                if let Some(cmd) = tok.next() {
                    if cmd == b"start" {
                        if let Some(sname) = tok.next() {
                            let mut found = false;
                            for i in 0..n {
                                if name_eq(&services[i].name, sname) {
                                    found = true;
                                    if pids[i] == 0 && services[i].is_ondemand() {
                                        start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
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
            }
        }
        // 回收退出的服务（非阻塞）。
        let mut status = 0i32;
        let pid = waitpid_nohang(-1, &mut status);
        if pid > 0 {
            for i in 0..n {
                if pids[i] == pid {
                    let svc = &services[i];
                    let code = exit_code(status);
                    put_str("[sysmgr] ");
                    put_name(&svc.name);
                    put_str(" exited code=");
                    put_u64(code as u64);
                    put_str(" restart=");
                    put_str(if svc.restart { "yes" } else { "no" });
                    put_str("\n");
                    if svc.restart {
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
                            put_name(&svc.name);
                            put_str(" restart disabled (crash loop)\n");
                            pids[i] = 0;
                        } else {
                            start_service(i, &services[..n], &mut pids, &pipe_r, &pipe_w);
                        }
                    } else {
                        pids[i] = 0;
                    }
                    break;
                }
            }
        }

        // 让出 CPU；每 10ms 一轮（/sys 转发请求需与 devmgr 同等响应粒度）。
        let req = libc::timespec { tv_sec: 0, tv_nsec: 10_000_000 };
        let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
    }
}
