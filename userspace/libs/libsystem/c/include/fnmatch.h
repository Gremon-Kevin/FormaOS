/* FormaOS C 运行时：<fnmatch.h>（POSIX 路径名匹配）。 */
#ifndef _FORMA_FNMATCH_H
#define _FORMA_FNMATCH_H

#include <sys/cdefs.h>

__BEGIN_DECLS

#define FNM_NOMATCH 1

#define FNM_NOESCAPE 0x01
#define FNM_PATHNAME 0x02
#define FNM_PERIOD 0x04
#define FNM_LEADING_DIR 0x08
#define FNM_CASEFOLD 0x10

#define FNM_FILE_NAME FNM_PATHNAME
#define FNM_IGNORECASE FNM_CASEFOLD

int fnmatch(const char *, const char *, int);

__END_DECLS

#endif /* _FORMA_FNMATCH_H */
