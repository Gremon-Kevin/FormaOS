/* FormaOS C 运行时：<assert.h>。 */
#ifndef _FORMA_ASSERT_H
#define _FORMA_ASSERT_H

#include <sys/cdefs.h>

__BEGIN_DECLS

void __assert_fail(const char *, const char *, unsigned int, const char *) __dead2;

__END_DECLS

#ifdef NDEBUG
#define assert(expr) ((void)0)
#else
#define assert(expr) \
	((expr) ? (void)0 : __assert_fail(#expr, __FILE__, __LINE__, __func__))
#endif

#endif /* _FORMA_ASSERT_H */
