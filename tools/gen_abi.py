# -*- coding: utf-8 -*-
# 一次性工具：按科学分区重写 abi/syscall_numbers.rs（BSD 谱系 + Forma 原生区）。
import re, io, json
import os

tmp = os.path.join(os.environ.get('TEMP', '/tmp'), 'mapping.json')
m = json.load(open(tmp))
bsd, nat = m['bsd'], m['nat']
nat['SYS_GETIFADDRS'] = 666
nat['SYS_SYSCONF'] = 670
nat['SYS_PRLIMIT64'] = 668
nat['SYS_REBOOT_HARD'] = 671
old_src = io.open('abi/syscall_numbers.rs', encoding='utf-8').read()
old = {k: int(v) for k, v in re.findall(r'pub const (SYS_\w+): u32 = (\d+);', old_src)}
mapping = {}
mapping.update(bsd)
mapping.update(nat)
oldnames = set(old) - {'SYS_NET_FIRST', 'SYS_NET_LAST', 'SYS_NETCTL', 'SYS_NET_POLL'}
missing = oldnames - set(mapping)
extra = set(mapping) - oldnames
assert not missing, sorted(missing)
assert not extra, sorted(extra)
allv = list(mapping.values())
assert len(allv) == len(set(allv)), 'dup numbers'

SECTIONS = [
 ('系统控制（BSD 谱系 + Forma 原生）', ['SYS_REBOOT', 'SYS_REBOOT_HARD', 'SYS_SYSLOG', 'SYS_BOOT_LOG_DUMP', 'SYS_RTC_READ', 'SYS_ARCH_PRCTL', 'SYS_GETRANDOM']),
 ('进程与线程（BSD 谱系 + Forma 原生）', ['SYS_EXIT', 'SYS_FORK', 'SYS_EXECVE', 'SYS_WAIT4', 'SYS_WAIT', 'SYS_EXIT_GROUP', 'SYS_CLONE', 'SYS_THREAD_EXIT', 'SYS_FUTEX', 'SYS_GETPID', 'SYS_GETPPID', 'SYS_GETTID', 'SYS_SET_TID_ADDRESS', 'SYS_GETPROCS', 'SYS_PTRACE', 'SYS_BRK', 'SYS_GETRLIMIT', 'SYS_PRLIMIT64', 'SYS_GETENV', 'SYS_SETENV', 'SYS_UNSETENV', 'SYS_SETUID', 'SYS_GETUID', 'SYS_SETGID', 'SYS_GETGID', 'SYS_SYSCONF']),
 ('内存与共享内存（BSD 谱系 + Forma 原生）', ['SYS_MMAP', 'SYS_MUNMAP', 'SYS_MPROTECT', 'SYS_MSYNC', 'SYS_SHM_CREATE', 'SYS_SHM_CREATE_EX', 'SYS_SHM_GET_ATTRS', 'SYS_SHM_GET_ATTRS_EX', 'SYS_SHM_MAP', 'SYS_SHM_RESIZE', 'SYS_SHM_UNMAP', 'SYS_RESIZE', 'SYS_SWAPOUT']),
 ('文件与目录（BSD 谱系 + Forma 原生）', ['SYS_OPEN', 'SYS_OPENAT', 'SYS_CREAT', 'SYS_READ', 'SYS_WRITE', 'SYS_CLOSE', 'SYS_LSEEK', 'SYS_STAT', 'SYS_STAT_META', 'SYS_FSTAT', 'SYS_FSTATAT', 'SYS_FSTAT_META', 'SYS_GETDENTS64', 'SYS_LINK', 'SYS_SYMLINK', 'SYS_READLINK', 'SYS_RENAME', 'SYS_RENAMEAT', 'SYS_UNLINK', 'SYS_UNLINKAT', 'SYS_MKDIR', 'SYS_MKDIRAT', 'SYS_RMDIR', 'SYS_MKNOD', 'SYS_CHMOD', 'SYS_FCHMOD', 'SYS_CHOWN', 'SYS_FCHOWN', 'SYS_FTRUNCATE', 'SYS_FSYNC', 'SYS_FCNTL', 'SYS_FLOCK', 'SYS_ACCESS', 'SYS_UTIMENSAT', 'SYS_FUTIMENS', 'SYS_GETCWD', 'SYS_CHDIR', 'SYS_FCHDIR', 'SYS_UMASK']),
 ('fd 管理与多路复用（BSD 谱系）', ['SYS_DUP', 'SYS_DUP2', 'SYS_PIPE', 'SYS_POLL', 'SYS_SELECT', 'SYS_IOCTL']),
 ('信号（BSD 谱系 + Forma 原生）', ['SYS_KILL', 'SYS_SIGACTION', 'SYS_SIGPROCMASK', 'SYS_SIGRETURN', 'SYS_SIGRESTORER', 'SYS_SIGNAL_CREATE', 'SYS_SIGNAL_POST', 'SYS_SIGNAL_WAIT', 'SYS_SIGNAL_TRYWAIT']),
 ('时间（BSD 谱系 + Forma 原生）', ['SYS_CLOCK_GETTIME', 'SYS_NANOSLEEP', 'SYS_CLOCK_NANOSLEEP', 'SYS_TIMERFD_CREATE', 'SYS_TIMERFD_SETTIME', 'SYS_TIMERFD_GETTIME']),
 ('调度（BSD 谱系 + Forma 原生）', ['SYS_SCHED_YIELD', 'SYS_SCHED_SETPARAM', 'SYS_SCHED_GETPARAM', 'SYS_SCHED_SETSCHEDULER', 'SYS_SCHED_GETSCHEDULER', 'SYS_SCHED_SETAFFINITY', 'SYS_SCHED_GETAFFINITY', 'SYS_SCHEDSTAT', 'SYS_LAST_SCHED']),
 ('终端与会话（BSD 谱系 + Forma 原生）', ['SYS_PTY_ALLOC', 'SYS_PTY_QUERY', 'SYS_PTY_OPEN_SLAVE', 'SYS_CONSOLE_WRITE', 'SYS_SYSTEM_WRITE', 'SYS_TTY_COL', 'SYS_TCGETPGRP', 'SYS_TCSETPGRP', 'SYS_SETSID', 'SYS_GETSID', 'SYS_SETPGID', 'SYS_GETPGID', 'SYS_GETPGRP']),
 ('端口 IPC（Forma 原生）', ['SYS_PORT_CREATE', 'SYS_PORT_SEND', 'SYS_PORT_RECV', 'SYS_PORT_POLL', 'SYS_PORT_TRYRECV', 'SYS_PORT_ACCEPT', 'SYS_PORT_SETOPT']),
 ('命名空间（Forma 原生）', ['SYS_NS_CREATE', 'SYS_NS_REGISTER', 'SYS_NS_REGISTER_NAMED', 'SYS_NS_UNREGISTER', 'SYS_NS_LOOKUP', 'SYS_NS_LOOKUP_IN', 'SYS_NS_LIST']),
 ('DSM 设备服务（Forma 原生）', ['SYS_DSM_DEVLIST', 'SYS_DSM_DRIVER_REGISTER', 'SYS_DSM_DRIVER_HEARTBEAT', 'SYS_DSM_DRIVER_UNREGISTER', 'SYS_DSM_EVENTS', 'SYS_DSM_HB_AGE', 'SYS_DSM_SET_STATE', 'SYS_DSM_SHM_CREATE', 'SYS_DSM_ATTACH', 'SYS_DSM_LOOKUP', 'SYS_DSM_SVC_REGISTER', 'SYS_DSM_SVC_QUERY']),
 ('动态装载（Forma 原生）', ['SYS_RTLD_ENTER', 'SYS_RTLD_EPOCH', 'SYS_RTLD_MAP_LIBRARY_PAGE', 'SYS_RTLD_MAP_SHARED_IMAGE_PAGE', 'SYS_RTLD_REGISTER_TLS', 'SYS_RTLD_UNREGISTER_TLS', 'SYS_RTLD_ROLLBACK_TLS', 'SYS_RTLD_TLS_MODULE_OFFSET', 'SYS_RTLD_REGISTER_FINI']),
 ('能力与安全（Forma 原生）', ['SYS_CAP_CREATE', 'SYS_CAP_CLONE', 'SYS_CAP_CLOSE', 'SYS_CAP_RESTRICT', 'SYS_CAP_GRANT', 'SYS_CAP_REVOKE', 'SYS_CAP_TRANSFER', 'SYS_CAP_QUERY', 'SYS_CAP_GET_TYPE', 'SYS_CAP_CLONE_RIGHTS', 'SYS_SANDBOX_CREATE', 'SYS_SANDBOX_ENTER', 'SYS_SANDBOX_SET_POLICY', 'SYS_SANDBOX_QUERY_POLICY', 'SYS_AUDIT_OPEN', 'SYS_AUDIT_READ', 'SYS_AUDIT_SET_FILTER', 'SYS_CRED_GET', 'SYS_CRED_SET', 'SYS_GROUP_GET', 'SYS_GROUP_SET', 'SYS_SECUREBITS', 'SYS_PRIVILEGE_DROP']),
 ('网络（BSD 谱系，实现时启用）', ['SYS_SOCKET', 'SYS_SOCKETPAIR', 'SYS_BIND', 'SYS_LISTEN', 'SYS_ACCEPT', 'SYS_CONNECT', 'SYS_SHUTDOWN', 'SYS_GETSOCKNAME', 'SYS_GETPEERNAME', 'SYS_SEND', 'SYS_RECV', 'SYS_SENDTO', 'SYS_RECVFROM', 'SYS_SENDMSG', 'SYS_RECVMSG', 'SYS_GETSOCKOPT', 'SYS_SETSOCKOPT']),
 ('网络辅助（Forma 原生）', ['SYS_GETIFADDRS', 'SYS_IF_NAMETOINDEX']),
]
placed = set()
out = []
out.append('// abi/syscall_numbers.rs — FormaOS syscall 编号唯一来源')
out.append('//')
out.append('// 编号分区原则（不沿用 Linux 编号顺序）：')
out.append('//   1. 经典 Unix 调用直接采用 FreeBSD 谱系编号（sys/kern/syscalls.master，')
out.append('//      与 BSD/macOS 传统一致，便于文献对照与生态迁移）；')
out.append('//   2. Forma 原生族（BSD 没有的调用）从 640 起按子系统分块，每块 16 宽；')
out.append('//      606-639 留给 FreeBSD 上游增长；')
out.append('//   3. 预留区：871-899 扩展、900-907 媒体、908-915 IOQ、916-923 AI 加速；')
out.append('//   4. 网络调用同样沿用 BSD 编号（socket=97 等），不设独立预留段；')
out.append('//   5. errno 数值保持 POSIX 标准。')
out.append('//')
out.append('// 本文件是 syscall 编号的唯一来源：任何其他位置的编号定义都是错误。')
out.append('// 修改编号 = 内核 + libsystem 同步重编译（两者均经 abi:: 命名常量引用）。')
out.append('')
for title, names in SECTIONS:
    out.append('// ---- ' + title + ' ----')
    rows = []
    for n in names:
        assert n in mapping, n
        assert n not in placed, 'dup place ' + n
        placed.add(n)
        rows.append((mapping[n], n))
    for nr, n in sorted(rows):
        out.append('pub const %s: u32 = %d;' % (n, nr))
    out.append('')
out.append('// ---- 预留区（尚未实现，禁止占用） ----')
out.append('// 871-899  扩展预留')
out.append('// 900-907  媒体管线预留（共享帧 + DSM 服务）')
out.append('// 908-915  IOQ 完成队列预留')
out.append('// 916-923  AI 加速器预留')
out.append('')
unplaced = set(mapping) - placed
assert not unplaced, sorted(unplaced)
io.open('abi/syscall_numbers.rs', 'w', encoding='utf-8', newline='\n').write('\n'.join(out) + '\n')
print('written; constants:', len(placed))
