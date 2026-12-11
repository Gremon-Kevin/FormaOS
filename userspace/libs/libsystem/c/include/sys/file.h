/* FormaOS C 运行时：<sys/file.h>（flock / 标准 fd 常量）。 */
#ifndef _FORMA_SYS_FILE_H
#define _FORMA_SYS_FILE_H

#include <sys/cdefs.h>

__BEGIN_DECLS

#define LOCK_SH 1
#define LOCK_EX 2
#define LOCK_NB 4
#define LOCK_UN 8

#define L_SET 0
#define L_INCR 1
#define L_XTND 2

int flock(int, int);

__END_DECLS

#endif /* _FORMA_SYS_FILE_H */
