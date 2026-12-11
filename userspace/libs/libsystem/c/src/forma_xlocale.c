/* FormaOS C 运行时：POSIX 2008 xlocale 的 `_l` 变体。
 *
 * libc++ 的 <locale> 在 POSIX 平台会调用 `strftime_l`/`strcoll_l`/
 * `nl_langinfo_l` 这类带 locale_t 的接口。这里把 locale_t 参数真正交给
 * locale 数据层（newlocale 返回的分类组合），不再一律退回全局 locale。
 *
 * 仍忽略 locale 参数的：ctype（所有 UTF-8 locale 共用 Unicode 表）与
 * strtod_l 家族（strtod 的 locale 处理只作用于全局 LC_NUMERIC）。
 */
#include <ctype.h>
#include <langinfo.h>
#include <locale.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>
#include <wctype.h>

#include "forma_locale_priv.h"

/* ---------------- <ctype.h> ---------------- */

int isalnum_l(int c, locale_t l) { (void)l; return isalnum(c); }
int isalpha_l(int c, locale_t l) { (void)l; return isalpha(c); }
int isblank_l(int c, locale_t l) { (void)l; return isblank(c); }
int iscntrl_l(int c, locale_t l) { (void)l; return iscntrl(c); }
int isdigit_l(int c, locale_t l) { (void)l; return isdigit(c); }
int isgraph_l(int c, locale_t l) { (void)l; return isgraph(c); }
int islower_l(int c, locale_t l) { (void)l; return islower(c); }
int isprint_l(int c, locale_t l) { (void)l; return isprint(c); }
int ispunct_l(int c, locale_t l) { (void)l; return ispunct(c); }
int isspace_l(int c, locale_t l) { (void)l; return isspace(c); }
int isupper_l(int c, locale_t l) { (void)l; return isupper(c); }
int isxdigit_l(int c, locale_t l) { (void)l; return isxdigit(c); }
int tolower_l(int c, locale_t l) { (void)l; return tolower(c); }
int toupper_l(int c, locale_t l) { (void)l; return toupper(c); }

/* ---------------- <string.h> ---------------- */

int strcoll_l(const char *a, const char *b, locale_t l) {
	return __forma_strcoll_locale(a, b, l);
}

size_t strxfrm_l(char *__restrict dst, const char *__restrict src, size_t n,
    locale_t l) {
	return __forma_strxfrm_locale(dst, src, n, l);
}

/* ---------------- <stdlib.h> ---------------- */

double strtod_l(const char *__restrict s, char **__restrict e, locale_t l) {
	(void)l;
	return strtod(s, e);
}
float strtof_l(const char *__restrict s, char **__restrict e, locale_t l) {
	(void)l;
	return strtof(s, e);
}
long double strtold_l(const char *__restrict s, char **__restrict e, locale_t l) {
	(void)l;
	return strtold(s, e);
}
long strtol_l(const char *__restrict s, char **__restrict e, int base, locale_t l) {
	(void)l;
	return strtol(s, e, base);
}
unsigned long strtoul_l(const char *__restrict s, char **__restrict e, int base,
    locale_t l) {
	(void)l;
	return strtoul(s, e, base);
}
long long strtoll_l(const char *__restrict s, char **__restrict e, int base,
    locale_t l) {
	(void)l;
	return strtoll(s, e, base);
}
unsigned long long strtoull_l(const char *__restrict s, char **__restrict e,
    int base, locale_t l) {
	(void)l;
	return strtoull(s, e, base);
}

/* ---------------- <time.h> ---------------- */

size_t strftime_l(char *__restrict dst, size_t cap, const char *__restrict fmt,
    const struct tm *__restrict tm, locale_t l) {
	return __forma_strftime(dst, cap, fmt, tm, __forma_time_of(l));
}

/* ---------------- <wchar.h> / <wctype.h> ---------------- */

int wcscoll_l(const wchar_t *a, const wchar_t *b, locale_t l) {
	return __forma_wcscoll_locale(a, b, l);
}

size_t wcsxfrm_l(wchar_t *__restrict dst, const wchar_t *__restrict src,
    size_t n, locale_t l) {
	return __forma_wcsxfrm_locale(dst, src, n, l);
}

int iswctype_l(wint_t c, wctype_t t, locale_t l) { (void)l; return iswctype(c, t); }
int iswalpha_l(wint_t c, locale_t l) { (void)l; return iswalpha(c); }
int iswdigit_l(wint_t c, locale_t l) { (void)l; return iswdigit(c); }
int iswspace_l(wint_t c, locale_t l) { (void)l; return iswspace(c); }
int iswprint_l(wint_t c, locale_t l) { (void)l; return iswprint(c); }
int iswupper_l(wint_t c, locale_t l) { (void)l; return iswupper(c); }
int iswlower_l(wint_t c, locale_t l) { (void)l; return iswlower(c); }
int iswcntrl_l(wint_t c, locale_t l) { (void)l; return iswcntrl(c); }
int iswpunct_l(wint_t c, locale_t l) { (void)l; return iswpunct(c); }
int iswxdigit_l(wint_t c, locale_t l) { (void)l; return iswxdigit(c); }
int iswblank_l(wint_t c, locale_t l) { (void)l; return iswblank(c); }
int iswgraph_l(wint_t c, locale_t l) { (void)l; return iswgraph(c); }
wint_t towlower_l(wint_t c, locale_t l) { (void)l; return towlower(c); }
wint_t towupper_l(wint_t c, locale_t l) { (void)l; return towupper(c); }

struct lconv *localeconv_l(locale_t l) {
	return __forma_lconv_of(l);
}
