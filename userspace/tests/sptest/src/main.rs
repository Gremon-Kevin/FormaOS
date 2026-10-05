// sptest — std Command::spawn 孤立测试(剥离 sudo-rs)。
// T1-T3 为回归基线;T4-T6 为失败层判别用例:
//   T4 全继承(无 /dev/null、无管道) → 失败=do_exec 核心(execve/dup2/信号)
//   T5 仅 stdin=null               → 失败=Stdio::Null(/dev/null 打开)
//   T6 仅 stdout=管道              → 失败=MakePipe/管道 fd 的 dup2
use std::process::Command;
use std::process::Stdio;

const CAT: &str = "/Apps/system/coreutils/cat";
const PASSWD: &str = "/etc/passwd"; // POSIX 兼容别名(物理 /Config/accounts/passwd)

fn main() {
    println!("sptest: std Command spawn isolation");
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
