/* FormaOS C 运行时：FreeBSD 源码兼容用的 sys/cdefs.h 最小实现。
 *
 * 只提供 FreeBSD libc 源文件实际用到的标注宏；不复制 FreeBSD 头文件。
 * 公开 ABI 头由本目录其余文件定义。
 */
#ifndef _FORMA_SYS_CDEFS_H
#define _FORMA_SYS_CDEFS_H

#ifdef __cplusplus
#define __BEGIN_DECLS extern "C" {
#define __END_DECLS }
#else
#define __BEGIN_DECLS
#define __END_DECLS
#endif

#define __CONCAT1(x, y) x##y
#define __CONCAT(x, y) __CONCAT1(x, y)
#define __STRING(x) #x
#define __XSTRING(x) __STRING(x)

#define __FBSDID(s) __IDSTRING(__CONCAT(__rcsid_, __LINE__), s)
#define __RCSID(s) __IDSTRING(__CONCAT(__rcsid_, __LINE__), s)
#define __IDSTRING(name, string) static const char name[] __unused = string

#define __unused __attribute__((__unused__))
#define __used __attribute__((__used__))
#define __dead2 __attribute__((__noreturn__))
#define __pure2 __attribute__((__const__))
#define __const const
#define __signed signed
#define __volatile volatile
#define __packed __attribute__((__packed__))
#define __aligned(x) __attribute__((__aligned__(x)))
#define __section(x) __attribute__((__section__(x)))
#define __weak_symbol __attribute__((__weak__))
#define __nonnull(x) __attribute__((__nonnull__(x)))
#define __result_use_check __attribute__((__warn_unused_result__))
#define __nosanitizeaddress
#define __nosanitizememory
#define __noinline __attribute__((__noinline__))
#define __always_inline inline __attribute__((__always_inline__))
/* C++ 里 restrict 不是关键字；统一用 __restrict__，两种语言都认。 */
#define __restrict __restrict__
#define __printflike(fmtarg, firstvararg) \
	__attribute__((__format__(__printf__, fmtarg, firstvararg)))
#define __printf0like(fmtarg, firstvararg) \
	__attribute__((__format__(__printf__, fmtarg, firstvararg)))
#define __scanflike(fmtarg, firstvararg) \
	__attribute__((__format__(__scanf__, fmtarg, firstvararg)))
#define __deprecated __attribute__((__deprecated__))
#define __DECONST(type, var) ((type)(unsigned long)(const void *)(var))
#define __DEVOLATILE(type, var) ((type)(unsigned long)(volatile void *)(var))
#define __DEQUALIFY(type, var) ((type)(unsigned long)(const volatile void *)(var))

/* ELF 弱别名：strcpy.c / strncpy.c / strrchr.c / strtok.c 使用。 */
#define __weak_reference(sym, alias) \
	__asm__(".weak " #alias);    \
	__asm__(".equ " #alias ", " #sym)

/* ELF 强别名：msun 的 s_scalbnf.c 用 __strong_reference(scalbnf, ldexpf)。 */
#define __strong_reference(sym, alias) \
	__asm__(".globl " #alias);     \
	__asm__(".equ " #alias ", " #sym)

#define __sym_compat(sym, impl, verid) /* not used */
#define __sym_default(sym, impl, verid) /* not used */

#endif /* _FORMA_SYS_CDEFS_H */
