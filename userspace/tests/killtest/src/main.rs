// killtest：诊断 kill 返回值 + errno。统一走 libc(libSystem) 封装,
// 程序禁止裸 syscall(用户约束,build.js verify 强制)。
use libc;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pid: i64 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(0);
    let sig: i64 = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let r2 = unsafe { libc::kill(pid as libc::c_int, sig as libc::c_int) };
    println!("kill({}, {}) = {}", pid, sig, r2);
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    println!("uid={} gid={}", uid, gid);
}
