/* FormaOS C 运行时：<sys/stat.h>
 *
 * 布局必须与 libsystem 的 Rust `stat`（Linux/glibc x86_64 语义）逐字段一致，
 * 否则 C 程序读到的 st_mode/st_size 会错位。
 *
 * 同时提供 glibc 风格的 `st_atim/st_mtim/st_ctim`（timespec）视图：它与
 * `st_atime + st_atime_nsec` 是同一块内存的两种写法（libc++ 的
 * <filesystem> 用 st_mtim，老代码用 st_atime）。
 */
#ifndef _FORMA_SYS_STAT_H
#define _FORMA_SYS_STAT_H

#include <sys/cdefs.h>
#include <sys/types.h>
#include <time.h>

__BEGIN_DECLS

struct stat {
	dev_t st_dev;
	ino_t st_ino;
	nlink_t st_nlink;
	mode_t st_mode;
	uid_t st_uid;
	gid_t st_gid;
	int __pad0;
	dev_t st_rdev;
	off_t st_size;
	blksize_t st_blksize;
	blkcnt_t st_blocks;
	union {
		struct timespec st_atim;
		struct {
			time_t st_atime;
			long st_atime_nsec;
		};
	};
	union {
		struct timespec st_mtim;
		struct {
			time_t st_mtime;
			long st_mtime_nsec;
		};
	};
	union {
		struct timespec st_ctim;
		struct {
			time_t st_ctime;
			long st_ctime_nsec;
		};
	};
	/* 注意：字段名不能用 `__unused`（sys/cdefs.h 里是属性宏）。 */
	long _forma_pad[3];
};

#define S_IFMT 0170000
#define S_IFIFO 0010000
#define S_IFCHR 0020000
#define S_IFDIR 0040000
#define S_IFBLK 0060000
#define S_IFREG 0100000
#define S_IFLNK 0120000
#define S_IFSOCK 0140000

#define S_ISUID 0004000
#define S_ISGID 0002000
#define S_ISVTX 0001000
#define S_IRWXU 00700
#define S_IRUSR 00400
#define S_IWUSR 00200
#define S_IXUSR 00100
#define S_IRWXG 00070
#define S_IRGRP 00040
#define S_IWGRP 00020
#define S_IXGRP 00010
#define S_IRWXO 00007
#define S_IROTH 00004
#define S_IWOTH 00002
#define S_IXOTH 00001

#define S_ISDIR(m) (((m) & S_IFMT) == S_IFDIR)
#define S_ISREG(m) (((m) & S_IFMT) == S_IFREG)
#define S_ISLNK(m) (((m) & S_IFMT) == S_IFLNK)
#define S_ISFIFO(m) (((m) & S_IFMT) == S_IFIFO)
#define S_ISCHR(m) (((m) & S_IFMT) == S_IFCHR)
#define S_ISBLK(m) (((m) & S_IFMT) == S_IFBLK)
#define S_ISSOCK(m) (((m) & S_IFMT) == S_IFSOCK)

/* utimensat() 的特殊时间值（libc++ 用它判断是否有 utimensat）。 */
#define UTIME_NOW ((1l << 30) - 1l)
#define UTIME_OMIT ((1l << 30) - 2l)

int stat(const char *__restrict, struct stat *__restrict);
int lstat(const char *__restrict, struct stat *__restrict);
int fstat(int, struct stat *);
int fstatat(int, const char *__restrict, struct stat *__restrict, int);
int chmod(const char *, mode_t);
int fchmod(int, mode_t);
int mkdir(const char *, mode_t);
int mkfifo(const char *, mode_t);
int utimensat(int, const char *__restrict, const struct timespec *__restrict,
    int);

__END_DECLS

#endif /* _FORMA_SYS_STAT_H */
