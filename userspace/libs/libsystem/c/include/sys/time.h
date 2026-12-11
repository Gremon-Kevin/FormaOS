/* FormaOS C 运行时：<sys/time.h>（libc++ 的 <filesystem>/<chrono> 需要）。 */
#ifndef _FORMA_SYS_TIME_H
#define _FORMA_SYS_TIME_H

#include <sys/cdefs.h>
#include <sys/types.h>
#include <time.h>

__BEGIN_DECLS

struct timeval {
	time_t tv_sec;
	suseconds_t tv_usec;
};

struct timezone {
	int tz_minuteswest;
	int tz_dsttime;
};

int gettimeofday(struct timeval *__restrict, void *__restrict);
int utimes(const char *, const struct timeval[2]);
int futimes(int, const struct timeval[2]);
int lutimes(const char *, const struct timeval[2]);

__END_DECLS

#endif /* _FORMA_SYS_TIME_H */
