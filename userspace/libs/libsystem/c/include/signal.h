/* FormaOS C 运行时：<signal.h>（POSIX 信号）。
 *
 * 信号编号与内核一致（kernel/src/process/process_types.rs，Linux 数值）。
 * sigset_t 与 libsystem 的 Rust 定义同宽（4×u64）；libsystem 的
 * sigprocmask/sigaction 只使用第 0 个字，且内部约定“信号 N = bit N-1”，
 * 因此这里的集合操作也按该约定实现。
 */
#ifndef _FORMA_SIGNAL_H
#define _FORMA_SIGNAL_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

typedef struct {
	unsigned long long __val[4];
} sigset_t;

typedef void (*sighandler_t)(int);
typedef sighandler_t sig_t;
typedef int sig_atomic_t;

#define SIG_DFL ((sighandler_t)0)
#define SIG_IGN ((sighandler_t)1)
#define SIG_ERR ((sighandler_t)-1)
#define SIG_HOLD ((sighandler_t)2)

/* Linux 编号（与内核 1:1）。 */
#define SIGHUP 1
#define SIGINT 2
#define SIGQUIT 3
#define SIGILL 4
#define SIGTRAP 5
#define SIGABRT 6
#define SIGIOT 6
#define SIGBUS 7
#define SIGFPE 8
#define SIGKILL 9
#define SIGUSR1 10
#define SIGSEGV 11
#define SIGUSR2 12
#define SIGPIPE 13
#define SIGALRM 14
#define SIGTERM 15
#define SIGSTKFLT 16
#define SIGCHLD 17
#define SIGCONT 18
#define SIGSTOP 19
#define SIGTSTP 20
#define SIGTTIN 21
#define SIGTTOU 22
#define SIGURG 23
#define SIGXCPU 24
#define SIGXFSZ 25
#define SIGVTALRM 26
#define SIGPROF 27
#define SIGWINCH 28
#define SIGIO 29
#define SIGPOLL SIGIO
#define SIGPWR 30
#define SIGSYS 31
#define SIGUNUSED SIGSYS

#define SIGRTMIN 32
#define SIGRTMAX 63
#define NSIG 64

/* sigprocmask(how) */
#define SIG_BLOCK 0
#define SIG_UNBLOCK 1
#define SIG_SETMASK 2

/* sa_flags（Linux 数值；内核目前只解释 SA_ONSTACK）。 */
#define SA_NOCLDSTOP 0x00000001
#define SA_NOCLDWAIT 0x00000002
#define SA_SIGINFO 0x00000004
#define SA_ONSTACK 0x08000000
#define SA_RESTART 0x10000000
#define SA_NODEFER 0x40000000
#define SA_RESETHAND 0x80000000
#define SA_RESTORER 0x04000000
#define SA_INTERRUPT 0x20000000

/* sigaltstack 的 stack_t（布局由 kernel 的 sigaltstack 约定：24 字节）。 */
typedef struct {
	void *ss_sp;
	int ss_flags;
	int __pad;
	size_t ss_size;
} stack_t;

#define SS_ONSTACK 1
#define SS_DISABLE 2
#define MINSIGSTKSZ 2048
#define SIGSTKSZ 8192

struct sigaction {
	sighandler_t sa_handler;
	sigset_t sa_mask;
	int sa_flags;
	void (*sa_restorer)(void);
};
/* 兼容直接访问 sa_sigaction 的代码（内核按 handler 解释）。 */
#define sa_sigaction sa_handler

struct siginfo_t {
	int si_signo;
	int si_errno;
	int si_code;
	int __pad0;
	union {
		int __pad[28];
		struct {
			pid_t si_pid;
			uid_t si_uid;
			int si_status;
		} __child;
	} __data;
};
typedef struct siginfo_t siginfo_t;

union sigval {
	int sival_int;
	void *sival_ptr;
};

/* sigwaitinfo/sigtimedwait 的返回结构用 siginfo_t。 */

sighandler_t signal(int, sighandler_t);
int sigaction(int, const struct sigaction *, struct sigaction *);
int sigprocmask(int, const sigset_t *, sigset_t *);
int sigsuspend(const sigset_t *);
int sigpending(sigset_t *);
int sigaltstack(const stack_t *, stack_t *);
int siginterrupt(int, int);
int kill(pid_t, int);
int killpg(pid_t, int);
int raise(int);
unsigned int alarm(unsigned int);
int pause(void);
int sigqueue(pid_t, int, union sigval);
int sigwait(const sigset_t *, int *);

void psignal(int, const char *);
char *strsignal(int);

static inline int sigemptyset(sigset_t *set) {
	if (set == 0)
		return -1;
	set->__val[0] = set->__val[1] = set->__val[2] = set->__val[3] = 0;
	return 0;
}

static inline int sigfillset(sigset_t *set) {
	if (set == 0)
		return -1;
	set->__val[0] = set->__val[1] = set->__val[2] = set->__val[3] = ~0ULL;
	return 0;
}

static inline int sigaddset(sigset_t *set, int sig) {
	if (set == 0 || sig <= 0 || sig >= NSIG)
		return -1;
	set->__val[(sig - 1) / 64] |= 1ULL << ((sig - 1) % 64);
	return 0;
}

static inline int sigdelset(sigset_t *set, int sig) {
	if (set == 0 || sig <= 0 || sig >= NSIG)
		return -1;
	set->__val[(sig - 1) / 64] &= ~(1ULL << ((sig - 1) % 64));
	return 0;
}

static inline int sigismember(const sigset_t *set, int sig) {
	if (set == 0 || sig <= 0 || sig >= NSIG)
		return -1;
	return (set->__val[(sig - 1) / 64] >> ((sig - 1) % 64)) & 1;
}

__END_DECLS

#endif /* _FORMA_SIGNAL_H */
