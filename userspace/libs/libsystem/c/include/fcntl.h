/* FormaOS C 运行时：<fcntl.h>（用户态 ABI，数值与 libsystem 的 open 一致）。
 *
 * 数值等于 Linux/FormaOS 用户态约定（见 userspace/libs/libc 的 O_* 常量），
 * 不是内核 vfs 内部表示。
 */
#ifndef _FORMA_FCNTL_H
#define _FORMA_FCNTL_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

#define O_RDONLY 0
#define O_WRONLY 1
#define O_RDWR 2
#define O_ACCMODE 3

#define O_CREAT 0x0040
#define O_EXCL 0x0080
#define O_TRUNC 0x0200
#define O_APPEND 0x0400
#define O_NONBLOCK 0x0800
#define O_DIRECTORY 0x10000
#define O_NOFOLLOW 0x20000
#define O_CLOEXEC 0x80000

/* at-family 的 dirfd 与 flag（与 Linux ABI 一致）。 */
#define AT_FDCWD (-100)
#define AT_SYMLINK_NOFOLLOW 0x100
#define AT_REMOVEDIR 0x200
#define AT_SYMLINK_FOLLOW 0x400
#define AT_EACCESS 0x200
#define AT_EMPTY_PATH 0x1000

int open(const char *, int, ...);
int openat(int, const char *, int, ...);

/* fcntl 命令（Linux 数值；libsystem 直接转内核）。 */
#define F_DUPFD 0
#define F_GETFD 1
#define F_SETFD 2
#define F_GETFL 3
#define F_SETFL 4
#define F_GETLK 5
#define F_SETLK 6
#define F_SETLKW 7
#define F_DUPFD_CLOEXEC 1030

#define FD_CLOEXEC 1

/* 记录锁（与 libsystem 的 Rust struct flock 布局一致）。 */
struct flock {
	short l_type;
	short l_whence;
	off_t l_start;
	off_t l_len;
	pid_t l_pid;
};

#define F_RDLCK 0
#define F_WRLCK 1
#define F_UNLCK 2

int fcntl(int, int, ...);

__END_DECLS

#endif /* _FORMA_FCNTL_H */
