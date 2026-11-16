// EXIT trap(`trap 'cmd' EXIT`):shell 退出前执行一次。
//
// 只实现 EXIT:INT/TERM 等信号动作需要与 read 循环和信号投递配合,
// 不能只存命令就假装生效——那会让 `trap ... INT` 静默失效。遇到不支持的
// 信号由 command::cmd_trap 明确报错。
use crate::io;

const CMD_MAX: usize = 256;

static mut EXIT_CMD: [u8; CMD_MAX] = [0; CMD_MAX];
static mut EXIT_LEN: usize = 0;
static mut RUNNING: bool = false;

/// 注册/覆盖 EXIT trap;空命令等价于清除。
pub(crate) fn set(cmd: &[u8]) -> bool {
    if cmd.len() >= CMD_MAX {
        return false;
    }
    unsafe {
        EXIT_CMD[..cmd.len()].copy_from_slice(cmd);
        EXIT_LEN = cmd.len();
    }
    true
}

pub(crate) fn clear() {
    unsafe { EXIT_LEN = 0 };
}

/// `trap` 无参数时列出。
pub(crate) fn print() {
    unsafe {
        if EXIT_LEN > 0 {
            io::puts(b"trap -- '");
            io::puts(&EXIT_CMD[..EXIT_LEN]);
            io::puts(b"' EXIT\n");
        }
    }
}

/// 执行并清除 EXIT trap。重复调用/在 trap 内再次退出都安全(递归保护)。
pub(crate) fn run_exit() {
    unsafe {
        if RUNNING || EXIT_LEN == 0 {
            return;
        }
        RUNNING = true;
        let n = EXIT_LEN;
        let mut buf = [0u8; CMD_MAX];
        buf[..n].copy_from_slice(&EXIT_CMD[..n]);
        EXIT_LEN = 0;
        crate::command::parse_and_run(&buf[..n]);
        RUNNING = false;
    }
}
