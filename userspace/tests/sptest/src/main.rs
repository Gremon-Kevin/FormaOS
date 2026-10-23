// sptest — std Command::spawn 孤立测试(剥离 sudo-rs)。
// T1-T3 为回归基线;T4-T6 为失败层判别用例:
//   T4 全继承(无 /dev/null、无管道) → 失败=do_exec 核心(execve/dup2/信号)
//   T5 仅 stdin=null               → 失败=Stdio::Null(/dev/null 打开)
//   T6 仅 stdout=管道              → 失败=MakePipe/管道 fd 的 dup2
use std::process::Command;
use std::process::Stdio;

const CAT: &str = "/Apps/system/coreutils/cat";
const PASSWD: &str = "/etc/passwd"; // POSIX 兼容别名(物理 /Config/accounts/passwd)

fn errno_of(r: i64) -> i32 {
    if r < 0 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
    } else {
        0
    }
}

/// 最裸的 pipe+fork+write+read（不经 std、不经 exec）。
fn raw_pipe_probe() {
    let mut fds = [0i32; 2];
    let pr = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if pr != 0 {
        println!("T0 raw pipe: pipe failed errno={}", errno_of(pr as i64));
        return;
    }
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            libc::close(fds[0]);
            libc::write(fds[1], b"ok".as_ptr() as *const libc::c_void, 2);
            libc::close(fds[1]);
            libc::_exit(0);
        }
    }
    unsafe { libc::close(fds[1]) };
    let mut b = [0u8; 4];
    let n = unsafe { libc::read(fds[0], b.as_mut_ptr() as *mut libc::c_void, 4) };
    println!("T0 raw pipe: n={} errno={}", n, errno_of(n as i64));
    unsafe { libc::close(fds[0]) };
    let mut st = 0i32;
    unsafe { libc::waitpid(pid, &mut st, 0) };
}

/// 同上，但子进程先 dup2 到 fd 1 再写。
fn raw_pipe_dup2_probe() {
    let mut fds = [0i32; 2];
    let pr = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if pr != 0 {
        println!("T0b raw dup2: pipe failed errno={}", errno_of(pr as i64));
        return;
    }
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            libc::close(fds[0]);
            libc::dup2(fds[1], 1);
            libc::close(fds[1]);
            libc::write(1, b"hi".as_ptr() as *const libc::c_void, 2);
            libc::_exit(0);
        }
    }
    unsafe { libc::close(fds[1]) };
    let mut b = [0u8; 4];
    let n = unsafe { libc::read(fds[0], b.as_mut_ptr() as *mut libc::c_void, 4) };
    println!("T0b raw dup2: n={} errno={}", n, errno_of(n as i64));
    unsafe { libc::close(fds[0]) };
    let mut st = 0i32;
    unsafe { libc::waitpid(pid, &mut st, 0) };
}

/// 只 pipe stdout，手动读——绕开 std `output()` 的 poll 双管道路径。
fn spawn_stdout_only() {
    use std::io::Read;
    let mut c = Command::new(CAT);
    c.arg(PASSWD);
    c.stdout(Stdio::piped());
    c.stderr(Stdio::null());
    c.stdin(Stdio::null());
    match c.spawn() {
        Ok(mut ch) => {
            let mut v = Vec::new();
            match ch.stdout.take() {
                Some(mut s) => match s.read_to_end(&mut v) {
                    Ok(_) => println!("T0c spawn+stdout-only: OK len={}", v.len()),
                    Err(e) => println!(
                        "T0c spawn+stdout-only: read ERR {} raw={:?}",
                        e,
                        e.raw_os_error()
                    ),
                },
                None => println!("T0c spawn+stdout-only: stdout missing"),
            }
            let _ = ch.wait();
        }
        Err(e) => println!(
            "T0c spawn+stdout-only: spawn ERR {} raw={:?}",
            e,
            e.raw_os_error()
        ),
    }
}

fn main() {
    println!("sptest: std Command spawn isolation");
    raw_pipe_probe();
    raw_pipe_dup2_probe();
    spawn_stdout_only();

    // 1. 绝对路径 + 无 pre_exec
    match Command::new(CAT).arg(PASSWD).output() {
        Ok(o) => println!(
            "T1 absolute: OK len={} stderr={}",
            o.stdout.len(),
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => println!("T1 absolute: ERR {} raw={:?}", e, e.raw_os_error()),
    }
    // 2. 带 pre_exec(root 下 setgid/setuid 自身,模拟 sudo 的 pre_exec)
    use std::os::unix::process::CommandExt;
    let r = unsafe {
        Command::new(CAT)
            .arg(PASSWD)
            .pre_exec(|| {
                let r = libc::setgid(0);
                if r != 0 { return Err(std::io::Error::last_os_error()); }
                let r = libc::setuid(0);
                if r != 0 { return Err(std::io::Error::last_os_error()); }
                Ok(())
            })
            .output()
    };
    match r {
        Ok(o) => println!(
            "T2 pre_exec: OK len={} stderr={}",
            o.stdout.len(),
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => println!("T2 pre_exec: ERR {} raw={:?}", e, e.raw_os_error()),
    }
    // 3. env_clear(模拟 sudo 的 env 重置)
    let r = Command::new(CAT).arg(PASSWD).env_clear().output();
    match r {
        Ok(o) => println!("T3 env_clear: OK len={}", o.stdout.len()),
        Err(e) => println!("T3 env_clear: ERR {} raw={:?}", e, e.raw_os_error()),
    }
    // 4. 全继承:不经 /dev/null 也不建管道
    match Command::new(CAT).arg(PASSWD).status() {
        Ok(st) => println!("T4 inherit: OK code={:?}", st.code()),
        Err(e) => println!("T4 inherit: ERR {} raw={:?}", e, e.raw_os_error()),
    }
    // 5. 仅 stdin=null(stdout/stderr 继承)
    match Command::new(CAT).arg(PASSWD).stdin(Stdio::null()).status() {
        Ok(st) => println!("T5 stdin-null: OK code={:?}", st.code()),
        Err(e) => println!("T5 stdin-null: ERR {} raw={:?}", e, e.raw_os_error()),
    }
    // 6. 仅 stdout=管道(stdin/stderr 继承;passwd 很小,不会塞满管道)
    match Command::new(CAT).arg(PASSWD).stdout(Stdio::piped()).status() {
        Ok(st) => println!("T6 stdout-pipe: OK code={:?}", st.code()),
        Err(e) => println!("T6 stdout-pipe: ERR {} raw={:?}", e, e.raw_os_error()),
    }
    println!("sptest: done");
}
