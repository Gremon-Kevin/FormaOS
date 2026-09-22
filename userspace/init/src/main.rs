#![feature(restricted_std)]


// ===== init：系统首个用户态进程（PID 1，引导器 + 看门狗） =====
//
// 职责（刻意精简）：
//   1. 挂载根文件系统（内核已完成 RedoxFS 挂载；本程序只做环境加载）
//   2. 启动 SSM（服务管理器），随后 SSM 接管所有服务的编排
//   3. 看门狗：按进程名查询关键服务，用内核调度统计
//      （sys_schedstat=349）监测运行时间推进；长时间不推进 => 僵死
//      => SIGKILL；SSM 的 waitpid 循环捕获退出并按策略重启
//
// init 本身不做任何服务管理——它是"点火器"。

use libc;

#[repr(C)]
#[derive(Copy, Clone)]
struct ProcInfo {
    pid: u32,
    ppid: u32,
    state: u8,
    _pad: [u8; 3],
    name: [u8; 16],
}
impl ProcInfo {
    const fn zero() -> Self {
        ProcInfo { pid: 0, ppid: 0, state: 0, _pad: [0; 3], name: [0; 16] }
    }
}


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
fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn load_environment_file(path: &[u8]) {
    let fd = unsafe { libc::open((path).as_ptr() as *const libc::c_char, libc::O_RDONLY as libc::c_int, 0) };
    if fd < 0 { return; }
    let mut buf = [0u8; 1024];
    let n = unsafe { libc::read(fd as u32 as i32, (&mut buf).as_mut_ptr() as *mut libc::c_void, (&mut buf).len() as usize) };
    unsafe { libc::close(fd as u32 as i32) };
    if n <= 0 { return; }
    let data = &buf[..(n as usize).min(buf.len())];
    let mut start = 0usize;
    for i in 0..=data.len() {
        if i != data.len() && data[i] != b'\n' { continue; }
        let line = &data[start..i];
        if let Some(eq) = line.iter().position(|&c| c == b'=') {
            if eq > 0 && eq < 64 {
                let mut key = [0u8; 64];
                let mut val = [0u8; 256];
                key[..eq].copy_from_slice(&line[..eq]);
                let vn = (line.len() - eq - 1).min(val.len() - 1);
                val[..vn].copy_from_slice(&line[eq + 1..eq + 1 + vn]);
                key[eq] = 0;
                val[vn] = 0;
                let _ = unsafe { libc::setenv(key.as_ptr() as *const libc::c_char, val.as_ptr() as *const libc::c_char, 1) };
            }
        }
        start = i + 1;
    }
}

fn load_environment() {
    load_environment_file(b"/Config/system/path.conf\0");
    load_environment_file(b"/Config/system/environment.conf\0");
}

// ===== 看门狗（init 内嵌，不做独立服务） =====
//
// 活性判定用内核 sys_last_sched（SYS 380）返回的“最近被调度时刻”：
// tty/sysmgr 每 10ms 醒来一次、每次运行不足一个 tick，runtime_ticks
// 长期不推进，若按 runtime 判定会把轻负载服务误杀（已实测）；只要
// 线程被调度器选中过（哪怕一条指令）last_sched 就推进，只有真正
// 僵死/饥饿的线程才会停滞，因此不会误杀。state==2（全阻塞）直接
// 重置，阻塞等输入属正常。tty 被 SIGKILL 后 console pty 槽仍被旧
// 会话占用会导致重启 alloc -16，正常情况不会触发。
const WATCHDOG_SERVICES: &[&[u8]] = &[b"sysmgr", b"tty"];
const WATCHDOG_SLOTS: usize = 8;

// 主循环每次迭代 sleep 100ms；每 WDOG_CHECK_LOOPS 次（~5s）检查一轮。
const WDOG_CHECK_LOOPS: u64 = 50;
// 连续 WDOG_STALL_MAX 轮不推进（~30s）=> 僵死。
const WDOG_STALL_MAX: u64 = 6;

/// 按进程名查 pid 与 state（内核 getprocs：pid/ppid/state/name[16]）。
/// 返回 (pid, state)；pid=0 表示未找到。state 与内核 ProcState 一致：
/// Free=0 / Running=1 / Sleeping=2 / Exiting=3 / Zombie=4。
fn find_pid_by_name(name: &[u8]) -> (i64, u8) {
    let mut buf = [ProcInfo::zero(); 32];
    let n = unsafe { libsystem::forma_api::forma_getprocs(buf.as_mut_ptr() as *mut u8, buf.len()) };
    for i in 0..n as usize {
        let e = &buf[i];
        if e.pid == 0 {
            continue;
        }
        let mut m = 0usize;
        while m < name.len() && m < 16 && e.name[m] == name[m] {
            m += 1;
        }
        if m == name.len() && (m == 16 || e.name[m] == 0 || e.name[m] == b' ') {
            return (e.pid as i64, e.state);
        }
    }
    (0, 0)
}

// ===== 输出（直写，不经 std 缓冲） =====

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

fn dump_boot_log() {
    let path = b"/State/boot.log\0";
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644) };
    if fd < 0 { return; }
    let mut buf = [0u8; 4096];
    loop {
        let n = unsafe { libsystem::forma_api::forma_boot_log_dump(buf.as_mut_ptr(), buf.len()) };
        if n <= 0 { break; }
        let w = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, n as usize) };
        if w <= 0 { break; }
        if (n as usize) < buf.len() { break; }
    }
    unsafe { libc::close(fd); }
    put_str("[init] boot.log dumped\n");
}

fn main() {
    put_str("[init] FormaOS init (PID 1)\n");
    load_environment();

    // 拉起 SSM；SSM 随后接管服务编排。
    let mut ssm_pid = fork();
    if ssm_pid == 0 {
        if exec(b"/System/bin/sysmgr\0") < 0 {
            exit(127);
        }
        exit(127);
    }
    dump_boot_log();
    put_str("[init] started sysmgr pid=");
    put_u64(ssm_pid as u64);
    put_str("\n");

    let mut wlast = [0u64; WATCHDOG_SLOTS];
    let mut wstall = [0u64; WATCHDOG_SLOTS];
    let mut loops = 0u64;

    loop {
        // 回收退出的子进程；SSM 退出则重启（SSM 自身崩溃由 init 兜底）。
        let mut status = 0i32;
        let pid = waitpid_nohang(-1, &mut status);
        if pid == ssm_pid {
            put_str("[init] sysmgr exited, restarting\n");
            ssm_pid = fork();
            if ssm_pid == 0 {
                if exec(b"/System/bin/sysmgr\0") < 0 {
                    exit(127);
                }
                exit(127);
            }
            put_str("[init] restarted ssm pid=");
            put_u64(ssm_pid as u64);
            put_str("\n");
            for s in wstall.iter_mut() {
                *s = 0;
            }
            for l in wlast.iter_mut() {
                *l = 0;
            }
        }

        // 看门狗轮询（每 ~5s 一轮）。
        loops += 1;
        if loops >= WDOG_CHECK_LOOPS {
            loops = 0;
            for i in 0..WATCHDOG_SERVICES.len() {
                let name = WATCHDOG_SERVICES[i];
                let (pid, state) = find_pid_by_name(name);
                if pid <= 0 {
                    continue; // 服务暂不在（如正在重启）
                }
                // activity now = "last scheduled tick", not runtime_ticks: light services
                // (tty/sysmgr wake every 10ms) run less than one tick each time,
                // runtime stalls forever and would be misjudged; any dispatch
                // (even one instruction) advances last_sched, so only truly
                // starved/stuck threads stop advancing.
                let t = unsafe { libsystem::forma_api::forma_last_sched(pid as i32) };
                // getprocs 返回的 state 是推导值：1=有可运行线程，2=全部线程阻塞。
                // 全阻塞（login 等输入、sysmgr 睡在 nanosleep）不是僵死：
                // 不推进 runtime 是正常的，重置计数避免误杀。
                if state == 2 {
                    wstall[i] = 0;
                    wlast[i] = t;
                    continue;
                }
                if wlast[i] != 0 && t == wlast[i] {
                    wstall[i] += 1;
                    if wstall[i] >= WDOG_STALL_MAX {
                        // Root-critical services (sysmgr/tty) must not be SIGKILLed
                        // until pty slots and child processes are reaped on owner
                        // exit: killing sysmgr here caused a tty pty alloc -16 restart
                        // storm, turning one heuristic misjudgement into total
                        // unavailability. state/last_sched are kernel heuristics;
                        // under tickless/SMP a briefly-unscheduled thread can be
                        // misreported as state=1. Report only; a real sysmgr exit is
                        // still restarted by the waitpid path above. Enable controlled
                        // auto-recovery after pty owner-release and heartbeat exist.
                        put_str("[init] watchdog: ");
                        put_name(name);
                        put_str(" appears stalled (pid=");
                        put_u64(pid as u64);
                        put_str(") - report only, not killing root service\n");
                        wstall[i] = 0;
                        wlast[i] = t;
                        continue;
                    }
                } else {
                    wstall[i] = 0;
                }
                wlast[i] = t;
            }
        }

        let req = libc::timespec { tv_sec: 0, tv_nsec: 100_000_000 };
        let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
    }
}
