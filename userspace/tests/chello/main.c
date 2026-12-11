/* chello：最小 C 程序启动 + POSIX 进程/信号语义的冒烟回归。
 *
 * 覆盖（都是真实程序移植会踩到的点）：
 *   - libsystem 的 _start → main(argc, argv)、environ、动态链接（PIE + interp）
 *   - fork + waitpid(WNOHANG|WUNTRACED|WCONTINUED)
 *   - wait3(WNOHANG|...)：zsh 的 SIGCHLD handler 用的形式
 *   - 信号 pending 后 sigsuspend（POSIX 原子换掩码）
 *   - SIGCHLD handler + sigsuspend（作业等待）
 *   - handler 内 wait3 循环 + sigsuspend（zsh 的真实模式）
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <signal.h>
#include <fcntl.h>
#include <sys/resource.h>
#include <sys/wait.h>

static volatile sig_atomic_t got_chld;
static volatile sig_atomic_t got_usr1;
static volatile sig_atomic_t got_chld3;
static volatile sig_atomic_t reaped3;

static void on_chld(int sig) {
	(void)sig;
	got_chld = 1;
}

static void on_usr1(int sig) {
	(void)sig;
	got_usr1 = 1;
}

static void on_chld3(int sig) {
	struct rusage ru;
	int st;
	pid_t w;
	(void)sig;
	while ((w = wait3(&st, WNOHANG | WUNTRACED | WCONTINUED, &ru)) > 0)
		reaped3++;
	got_chld3 = 1;
}

static sigset_t only_int(void) {
	sigset_t set;
	sigemptyset(&set);
	sigaddset(&set, SIGINT);
	return set;
}

int main(int argc, char **argv) {
	char **e = environ;
	int n = 0;
	while (e && e[n])
		n++;
	printf("chello argc=%d argv0=%s env=%d\n", argc, argv ? argv[0] : "(null)", n);
	fflush(stdout);

	/* /dev/null 的读端（POSIX 程序普遍 `</dev/null`）。 */
	{
		int fd = open("/dev/null", O_RDONLY);
		char b = 0;
		int rn = fd >= 0 ? (int)read(fd, &b, 1) : -99;
		if (fd >= 0)
			close(fd);
		printf("nullfd=%d nullread=%d\n", fd, rn);
		fflush(stdout);
	}

	/* 1. fork + waitpid（带 zsh 使用的 flags）。 */
	pid_t pid = fork();
	if (pid == 0)
		_exit(7);
	int status = 0;
	pid_t r;
	do {
		r = waitpid(pid, &status, WNOHANG | WUNTRACED | WCONTINUED);
	} while (r == 0);
	printf("wait r=%d status=%d\n", (int)r, status);
	fflush(stdout);

	/* 2. wait3 直接调用。 */
	{
		struct rusage ru;
		memset(&ru, 0, sizeof(ru));
		pid = fork();
		if (pid == 0)
			_exit(15);
		int st = 0;
		pid_t w;
		do {
			w = wait3(&st, WNOHANG | WUNTRACED | WCONTINUED, &ru);
		} while (w == 0);
		printf("wait3 direct r=%d status=%d\n", (int)w, st);
		fflush(stdout);
	}

	/* 3. pending 信号 + sigsuspend。 */
	{
		struct sigaction sa;
		memset(&sa, 0, sizeof(sa));
		sa.sa_handler = on_usr1;
		sigemptyset(&sa.sa_mask);
		sigaction(SIGUSR1, &sa, NULL);
		sigset_t set = only_int();
		raise(SIGUSR1);
		while (!got_usr1)
			sigsuspend(&set);
		printf("usr1 got=%d\n", (int)got_usr1);
		fflush(stdout);
	}

	/* 4. SIGCHLD handler + sigsuspend。 */
	{
		struct sigaction sa;
		memset(&sa, 0, sizeof(sa));
		sa.sa_handler = on_chld;
		sigemptyset(&sa.sa_mask);
		sa.sa_flags = 0;
		if (sigaction(SIGCHLD, &sa, NULL) != 0) {
			printf("sigaction failed\n");
			fflush(stdout);
			return 1;
		}
		sigset_t set = only_int();
		pid = fork();
		if (pid == 0)
			_exit(9);
		int spins = 0;
		while (!got_chld && spins < 1000) {
			sigsuspend(&set);
			spins++;
		}
		status = 0;
		r = waitpid(pid, &status, 0);
		printf("sigchld got=%d r=%d status=%d spins=%d\n", (int)got_chld,
		    (int)r, status, spins);
		fflush(stdout);
	}

	/* 5. handler 内 wait3 + sigsuspend（zsh 的作业等待模式）。 */
	{
		struct sigaction sa;
		memset(&sa, 0, sizeof(sa));
		sa.sa_handler = on_chld3;
		sigemptyset(&sa.sa_mask);
		sa.sa_flags = 0;
		int rc = sigaction(SIGCHLD, &sa, NULL);
		(void)rc;
		got_chld3 = 0;
		reaped3 = 0;
		sigset_t set = only_int();
		pid = fork();
		if (pid == 0)
			_exit(13);
		int spins = 0;
		while (!got_chld3 && spins < 1000) {
			sigsuspend(&set);
			spins++;
		}
		printf("sigchld3 got=%d reaped=%d spins=%d\n", (int)got_chld3,
		    (int)reaped3, spins);
		fflush(stdout);
	}
	/* 6. fork + exec（真实外部程序，stdin 用 /Config/sudoers）。 */
	{
		pid = fork();
		if (pid == 0) {
			int fd = open("/Config/sudoers", O_RDONLY);
			if (fd >= 0) {
				dup2(fd, 0);
				close(fd);
			}
			char *av[] = {(char *)"sort", NULL};
			execv("/Apps/system/coreutils/sort", av);
			_exit(127);
		}
		status = 0;
		r = waitpid(pid, &status, 0);
		printf("execv wait r=%d status=%d\n", (int)r, status);
		fflush(stdout);
	}

	/* 7. 同上，但显式传 environ（zsh 的 execve 形式）。 */
	{
		pid = fork();
		if (pid == 0) {
			int fd = open("/Config/sudoers", O_RDONLY);
			if (fd >= 0) {
				dup2(fd, 0);
				close(fd);
			}
			char *av[] = {(char *)"sort", NULL};
			execve("/Apps/system/coreutils/sort", av, environ);
			_exit(127);
		}
		status = 0;
		r = waitpid(pid, &status, 0);
		printf("execve wait r=%d status=%d\n", (int)r, status);
		fflush(stdout);
	}
	return 0;
}
