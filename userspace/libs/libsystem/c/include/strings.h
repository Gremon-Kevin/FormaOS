/* FormaOS C 运行时：<strings.h>（BSD 扩展）。 */
#ifndef _FORMA_STRINGS_H
#define _FORMA_STRINGS_H

#include <stddef.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

int bcmp(const void *, const void *, size_t);
void bcopy(const void *, void *, size_t);
void bzero(void *, size_t);

int ffs(int);
int ffsl(long);
int ffsll(long long);
int fls(int);
int flsl(long);
int flsll(long long);

char *index(const char *, int);
char *rindex(const char *, int);

__END_DECLS

#endif /* _FORMA_STRINGS_H */
