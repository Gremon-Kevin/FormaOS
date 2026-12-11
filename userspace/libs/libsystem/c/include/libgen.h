/* FormaOS C 运行时：<libgen.h>（POSIX basename/dirname）。
 *
 * 注意：POSIX 的 basename/dirname 会修改入参字符串，与 <string.h> 无关。
 */
#ifndef _FORMA_LIBGEN_H
#define _FORMA_LIBGEN_H

#include <sys/cdefs.h>

__BEGIN_DECLS

char *basename(char *);
char *dirname(char *);

__END_DECLS

#endif /* _FORMA_LIBGEN_H */
