/* FormaOS C 运行时：<unistd.h>（P1/P2 需要的文件/描述符接口）。
 *
 * 只声明 libsystem 已经导出（Rust 实现）的那部分；新增的 C 侧实现也在这里
 * 对外声明，保证"同一个 API 只有一个入口"。
 */
#ifndef _FORMA_UNISTD_H
#define _FORMA_UNISTD_H

#include <stddef.h>
#include <sys/cdefs.h>
#include <sys/types.h>

struct timespec;

__BEGIN_DECLS

ssize_t read(int, void *, size_t);
ssize_t write(int, const void *, size_t);
int close(int);
off_t lseek(int, off_t, int);
int isatty(int);
int unlink(const char *);
int rmdir(const char *);
int access(const char *, int);
char *getlogin(void);
int chdir(const char *);
int fchdir(int);
char *getcwd(char *, size_t);
int link(const char *, const char *);
int symlink(const char *, const char *);
ssize_t readlink(const char *__restrict, char *__restrict, size_t);
char *realpath(const char *__restrict, char *__restrict);
int ftruncate(int, off_t);
int truncate(const char *, off_t);
int fchmodat(int, const char *, mode_t, int);
int unlinkat(int, const char *, int);
int mkdirat(int, const char *, mode_t);
int faccessat(int, const char *, int, int);
int fchownat(int, const char *, uid_t, gid_t, int);
int linkat(int, const char *, int, const char *, int);
int symlinkat(const char *, int, const char *);
ssize_t readlinkat(int, const char *__restrict, char *__restrict, size_t);
int utimensat(int, const char *__restrict, const struct timespec *__restrict,
    int);
long pathconf(const char *, int);
long fpathconf(int, int);
pid_t getpid(void);
pid_t getppid(void);
pid_t fork(void);
pid_t vfork(void);
int execve(const char *, char *const[], char *const[]);
int execv(const char *, char *const[]);
int execvp(const char *, char *const[]);
int pipe(int[2]);
int dup(int);
int dup2(int, int);
pid_t getpgrp(void);
pid_t getpgid(pid_t);
pid_t getsid(pid_t);
pid_t setsid(void);
int setpgid(pid_t, pid_t);
int getgroups(int, gid_t *);
int setgroups(int, const gid_t *);
int chown(const char *, uid_t, gid_t);
int fchown(int, uid_t, gid_t);
int lchown(const char *, uid_t, gid_t);
int gethostname(char *, size_t);
int setuid(uid_t);
int seteuid(uid_t);
int setgid(gid_t);
int setegid(gid_t);
int setreuid(uid_t, uid_t);
int setregid(gid_t, gid_t);
int setresuid(uid_t, uid_t, uid_t);
int setresgid(gid_t, gid_t, gid_t);
int getresuid(uid_t *, uid_t *, uid_t *);
int getresgid(gid_t *, gid_t *, gid_t *);
int nice(int);
int getpriority(int, id_t);
int setpriority(int, id_t, int);
int fsync(int);
int fdatasync(int);
void sync(void);
char *ttyname(int);
int ttyname_r(int, char *, size_t);
int chroot(const char *);
mode_t umask(mode_t);
uid_t getuid(void);
uid_t geteuid(void);
gid_t getgid(void);
gid_t getegid(void);
unsigned int sleep(unsigned int);
int usleep(unsigned int);
void _exit(int) __attribute__((__noreturn__));

/* access(2) 的 mode 位 */
#define F_OK 0
#define X_OK 1
#define W_OK 2
#define R_OK 4

/* pathconf 项（libc++ 的 <filesystem> 只用 _PC_PATH_MAX）。 */
#define _PC_LINK_MAX 0
#define _PC_MAX_CANON 1
#define _PC_MAX_INPUT 2
#define _PC_NAME_MAX 3
#define _PC_PATH_MAX 4
#define _PC_PIPE_BUF 5
#define _PC_CHOWN_RESTRICTED 6
#define _PC_NO_TRUNC 7
#define _PC_VDISABLE 8

/* sysconf 项（数值与 glibc/libsystem 的 Rust 侧一致）。 */
#define _SC_ARG_MAX 0
#define _SC_CHILD_MAX 1
#define _SC_CLK_TCK 2
#define _SC_NGROUPS_MAX 3
#define _SC_OPEN_MAX 4
#define _SC_JOB_CONTROL 7
#define _SC_SAVED_IDS 8
#define _SC_TIMERS 11
#define _SC_PAGESIZE 30
#define _SC_PAGE_SIZE _SC_PAGESIZE
#define _SC_THREADS 67
#define _SC_THREAD_SAFE_FUNCTIONS 68
#define _SC_THREAD_STACK_MIN 75
#define _SC_NPROCESSORS_CONF 83
#define _SC_NPROCESSORS_ONLN 84
#define _SC_PHYS_PAGES 85
#define _SC_ATEXIT_MAX 87

long sysconf(int);

/* lseek(2) 的 whence（与 stdio.h 的 SEEK_* 同值） */
#ifndef SEEK_SET
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#endif

/* POSIX 能力声明：libc++ 的 chrono/thread/filesystem 靠这些宏选择实现
 * （例如 chrono.cpp 在 `_POSIX_TIMERS > 0` 时用 clock_gettime）。
 * 只声明我们确实提供的：timer、monotonic clock、线程、进程。 */
#define _POSIX_VERSION 200809L
#define _POSIX_TIMERS 200809L
#define _POSIX_MONOTONIC_CLOCK 200809L
#define _POSIX_THREADS 200809L
#define _POSIX_THREAD_SAFE_FUNCTIONS 200809L
#define _POSIX_BARRIERS 200809L
#define _POSIX_SEMAPHORES 200809L
#define _POSIX_MESSAGE_PASSING 200809L
#define _POSIX_SHARED_MEMORY_OBJECTS 200809L
#define _POSIX_ASYNCHRONOUS_IO 200809L
#define _POSIX_REALTIME_SIGNALS 200809L
#define _POSIX_SPIN_LOCKS 200809L
#define _POSIX_READER_WRITER_LOCKS 200809L
#define _POSIX_CLOCK_SELECTION 200809L
#define _POSIX_CPUTIME 200809L
#define _POSIX_THREAD_CPUTIME 200809L
#define _POSIX_PRIORITY_SCHEDULING 200809L
#define _POSIX_FSYNC 200809L
#define _POSIX_MAPPED_FILES 200809L
#define _POSIX_MEMORY_PROTECTION 200809L

extern char **environ;

__END_DECLS

#endif /* _FORMA_UNISTD_H */
