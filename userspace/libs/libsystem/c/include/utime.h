/* FormaOS C 运行时：<utime.h>（旧式时间戳接口）。 */
#ifndef _FORMA_UTIME_H
#define _FORMA_UTIME_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

struct utimbuf {
	time_t actime;
	time_t modtime;
};

int utime(const char *, const struct utimbuf *);

__END_DECLS

#endif /* _FORMA_UTIME_H */
