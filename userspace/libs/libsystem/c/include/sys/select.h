/* FormaOS C 运行时：<sys/select.h>（select/pselect）。
 *
 * fd_set 是 1024 位的位图（16×u64）；FD_ZERO/FD_SET/FD_CLR/FD_ISSET 在
 * libsystem 里是真实函数（不是宏），这里直接声明。
 */
#ifndef _FORMA_SYS_SELECT_H
#define _FORMA_SYS_SELECT_H

#include <sys/cdefs.h>
#include <sys/types.h>
#include <signal.h>

__BEGIN_DECLS

#define FD_SETSIZE 1024

typedef struct {
	unsigned long long fds_bits[16];
} fd_set;

void FD_ZERO(fd_set *);
void FD_SET(int, fd_set *);
void FD_CLR(int, fd_set *);
int FD_ISSET(int, const fd_set *);

struct timeval;
struct timespec;

int select(int, fd_set *, fd_set *, fd_set *, struct timeval *);
int pselect(int, fd_set *, fd_set *, fd_set *, const struct timespec *,
    const sigset_t *);

__END_DECLS

#endif /* _FORMA_SYS_SELECT_H */
