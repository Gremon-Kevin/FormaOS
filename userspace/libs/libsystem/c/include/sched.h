/* FormaOS C 运行时：<sched.h>（P5a 只提供 libc++ 线程支持用到的子集）。 */
#ifndef _FORMA_SCHED_H
#define _FORMA_SCHED_H

#include <sys/types.h>
#include <sys/cdefs.h>

struct sched_param {
	int sched_priority;
};

#define SCHED_OTHER 0
#define SCHED_FIFO 1
#define SCHED_RR 2

__BEGIN_DECLS

int sched_yield(void);
int sched_get_priority_max(int);
int sched_get_priority_min(int);
int sched_setscheduler(pid_t, int, const struct sched_param *);
int sched_getscheduler(pid_t);
int sched_getparam(pid_t, struct sched_param *);

__END_DECLS

#endif /* _FORMA_SCHED_H */
