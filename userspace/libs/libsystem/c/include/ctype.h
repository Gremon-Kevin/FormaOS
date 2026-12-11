/* FormaOS C 运行时：<ctype.h>（C locale）。
 *
 * FreeBSD 的 isctype.c 依赖 xlocale/rune 表，P0 不引入；
 * 这里按 C locale 语义自行实现（见 c/src/forma_ctype.c）。
 */
#ifndef _FORMA_CTYPE_H
#define _FORMA_CTYPE_H

#include <sys/cdefs.h>

__BEGIN_DECLS

int isalnum(int);
int isalpha(int);
int isascii(int);
int isblank(int);
int iscntrl(int);
int isdigit(int);
int isgraph(int);
int islower(int);
int isprint(int);
int ispunct(int);
int isspace(int);
int isupper(int);
int isxdigit(int);
int toascii(int);
int tolower(int);
int toupper(int);
int digittoint(int);

/* POSIX 2008 xlocale 变体：只有 C locale，locale 参数被忽略。 */
#include <locale.h>
int isalnum_l(int, locale_t);
int isalpha_l(int, locale_t);
int isblank_l(int, locale_t);
int iscntrl_l(int, locale_t);
int isdigit_l(int, locale_t);
int isgraph_l(int, locale_t);
int islower_l(int, locale_t);
int isprint_l(int, locale_t);
int ispunct_l(int, locale_t);
int isspace_l(int, locale_t);
int isupper_l(int, locale_t);
int isxdigit_l(int, locale_t);
int tolower_l(int, locale_t);
int toupper_l(int, locale_t);

__END_DECLS

#endif /* _FORMA_CTYPE_H */
