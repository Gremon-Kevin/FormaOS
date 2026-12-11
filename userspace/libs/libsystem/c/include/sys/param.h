/* FormaOS C 运行时：<sys/param.h>（BSD 代码需要的少量工具宏）。 */
#ifndef _FORMA_SYS_PARAM_H
#define _FORMA_SYS_PARAM_H

#include <sys/types.h>
#include <limits.h>

#define MAXPATHLEN 1024
#define PATH_MAX 1024
#define MAXLOGNAME 33
#define MAXHOSTNAMELEN 256

#ifndef MIN
#define MIN(a, b) ((a) < (b) ? (a) : (b))
#endif
#ifndef MAX
#define MAX(a, b) ((a) > (b) ? (a) : (b))
#endif

#define howmany(x, y) (((x) + ((y) - 1)) / (y))
#define roundup(x, y) ((((x) + ((y) - 1)) / (y)) * (y))
#define rounddown(x, y) (((x) / (y)) * (y))
#define powerof2(x) ((((x) - 1) & (x)) == 0)
#define nitems(x) (sizeof(x) / sizeof((x)[0]))

#define MAXPHYS (64 * 1024)

#endif /* _FORMA_SYS_PARAM_H */
