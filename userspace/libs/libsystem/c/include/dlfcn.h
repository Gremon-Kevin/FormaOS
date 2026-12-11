/* FormaOS C 运行时：<dlfcn.h>（动态加载；libsystem 转调 dynlinker）。 */
#ifndef _FORMA_DLFCN_H
#define _FORMA_DLFCN_H

#include <sys/cdefs.h>

__BEGIN_DECLS

#define RTLD_LAZY 0x0001
#define RTLD_NOW 0x0002
#define RTLD_NOLOAD 0x0004
#define RTLD_DEEPBIND 0x0008
#define RTLD_GLOBAL 0x0100
#define RTLD_LOCAL 0
#define RTLD_NODELETE 0x1000
#define RTLD_NEXT ((void *)-1L)
#define RTLD_DEFAULT ((void *)0L)

void *dlopen(const char *, int);
void *dlsym(void *, const char *);
int dlclose(void *);
char *dlerror(void);
void *dladdr(const void *, void *);

__END_DECLS

#endif /* _FORMA_DLFCN_H */
