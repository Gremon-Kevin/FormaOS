/* forma_posix.c：POSIX 兼容薄层（C 侧补齐 libsystem 未提供的少量入口）。
 *
 * 只放“没有独立实现价值的胶水”：结构转换、旧接口转发、以及内核暂无
 * 对应能力的诚实降级。真实语义仍在 libsystem（Rust）或内核里。
 */
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/times.h>
#include <sys/time.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>
#include <utime.h>

/* ---------------- 时间 ---------------- */

/* libsystem 之前没有 time()（Rust 侧只用 clock_gettime）。 */
time_t time(time_t *tloc) {
	struct timespec ts;
	if (clock_gettime(CLOCK_REALTIME, &ts) != 0)
		return (time_t)-1;
	if (tloc != NULL)
		*tloc = ts.tv_sec;
	return ts.tv_sec;
}

double difftime(time_t t1, time_t t0) { return (double)(t1 - t0); }

/* ---------------- 临时文件 ---------------- */

/* 已废弃但 zsh 默认使用（非 DEBUG 构建走 mktemp 而非 mkstemp）。只替换
 * 末尾 6 个 X，不创建文件；调用方负责 O_EXCL 语义。 */
char *mktemp(char *tmpl) {
	static unsigned counter;
	size_t n;
	if (tmpl == NULL)
		return NULL;
	n = strlen(tmpl);
	if (n < 6 || strcmp(tmpl + n - 6, "XXXXXX") != 0) {
		errno = EINVAL;
		return NULL;
	}
	static const char cs[] =
	    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
	unsigned v = (unsigned)getpid() * 2654435761u +
	    (++counter) * 40503u + (unsigned)time(NULL);
	for (int i = 0; i < 6; i++) {
		tmpl[n - 6 + i] = cs[v % 62];
		v /= 62;
	}
	return tmpl;
}

/* ---------------- 终端 ---------------- */

char *ttyname(int fd) {
	static char buf[128];
	if (ttyname_r(fd, buf, sizeof(buf)) != 0)
		return NULL;
	return buf;
}

/* ---------------- 等待 ---------------- */

pid_t wait(int *status) { return wait4(-1, status, 0, NULL); }

pid_t wait3(int *status, int options, struct rusage *rusage) {
	return wait4(-1, status, options, rusage);
}

/* ---------------- 资源 ---------------- */

int getrusage(int who, struct rusage *usage) {
	if (usage == NULL) {
		errno = EFAULT;
		return -1;
	}
	memset(usage, 0, sizeof(*usage));
	if (who == RUSAGE_SELF) {
		struct timespec ts;
		if (clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts) == 0) {
			usage->ru_utime.tv_sec = ts.tv_sec;
			usage->ru_utime.tv_usec = ts.tv_nsec / 1000;
		}
	}
	return 0;
}

/* zsh 的 times 内建/REPORTTIME 用；没有子进程记账，子女时间恒 0。 */
clock_t times(struct tms *buf) {
	struct timespec ts;
	if (buf == NULL) {
		errno = EFAULT;
		return (clock_t)-1;
	}
	buf->tms_utime = 0;
	buf->tms_stime = 0;
	buf->tms_cutime = 0;
	buf->tms_cstime = 0;
	if (clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts) == 0)
		buf->tms_utime = (clock_t)ts.tv_sec * 100 + ts.tv_nsec / 10000000;
	if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0)
		return (clock_t)-1;
	return (clock_t)ts.tv_sec * 100 + ts.tv_nsec / 10000000;
}

/* ---------------- 旧式时间戳 ---------------- */

int utime(const char *path, const struct utimbuf *times) {
	struct timeval tv[2];
	if (times == NULL)
		return utimes(path, NULL);
	tv[0].tv_sec = times->actime;
	tv[0].tv_usec = 0;
	tv[1].tv_sec = times->modtime;
	tv[1].tv_usec = 0;
	return utimes(path, tv);
}

/* ---------------- 信号 ---------------- */

/* 内核总是“重启/中断”按 syscall 自身策略处理，没有 per-signal 开关。 */
int siginterrupt(int sig, int flag) {
	(void)sig;
	(void)flag;
	return 0;
}

static const char *const sig_names[] = {
    "Unknown signal",     /* 0 */
    "Hangup",             /* SIGHUP */
    "Interrupt",          /* SIGINT */
    "Quit",               /* SIGQUIT */
    "Illegal instruction",/* SIGILL */
    "Trace/breakpoint trap",
    "Aborted",
    "Bus error",
    "Floating point exception",
    "Killed",
    "User defined signal 1",
    "Segmentation fault",
    "User defined signal 2",
    "Broken pipe",
    "Alarm clock",
    "Terminated",
    "Stack fault",
    "Child exited",
    "Continued",
    "Stopped (signal)",
    "Stopped",
    "Stopped (tty input)",
    "Stopped (tty output)",
    "Urgent I/O condition",
    "CPU time limit exceeded",
    "File size limit exceeded",
    "Virtual timer expired",
    "Profiling timer expired",
    "Window changed",
    "I/O possible",
    "Power failure",
    "Bad system call",
};

char *strsignal(int sig) {
	static char unknown[32];
	if (sig > 0 && sig < (int)(sizeof(sig_names) / sizeof(sig_names[0])))
		return (char *)sig_names[sig];
	snprintf(unknown, sizeof(unknown), "Signal %d", sig);
	return unknown;
}

void psignal(int sig, const char *s) {
	const char *msg = strsignal(sig);
	if (s != NULL && *s != '\0')
		fprintf(stderr, "%s: %s\n", s, msg);
	else
		fprintf(stderr, "%s\n", msg);
}

/* ---------------- poll ---------------- */

int ppoll(struct pollfd *fds, nfds_t nfds, const struct timespec *timeout,
    const sigset_t *sigmask) {
	int ms = -1;
	if (timeout != NULL) {
		long long v = (long long)timeout->tv_sec * 1000 +
		    (timeout->tv_nsec + 999999) / 1000000;
		if (v > 0x7fffffff)
			v = 0x7fffffff;
		ms = (int)v;
	}
	(void)sigmask; /* 内核 poll 不支持原子换掩码；调用方需自行配对。 */
	return poll(fds, nfds, ms);
}
