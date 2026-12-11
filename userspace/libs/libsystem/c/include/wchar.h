/* FormaOS C 运行时：<wchar.h>（C99 宽字符，C locale：一字节 = 一字符）。
 *
 * 语义范围：只支持 C/POSIX locale。`wchar_t` 是 32 位 Unicode 码位，但
 * `mbrtowc`/`wcrtomb` 在 C locale 下把每个字节映射成同值宽字符（0..255），
 * 与 glibc/FreeBSD 的 C locale 行为一致。宽字符的排序（wcscoll）和变换
 * （wcsxfrm）退化为码位比较/复制。
 */
#ifndef _FORMA_WCHAR_H
#define _FORMA_WCHAR_H

#include <stddef.h>
#include <stdio.h>
#include <locale.h>
#include <sys/cdefs.h>

typedef __WINT_TYPE__ wint_t;

struct tm;

/* wctype_t/wctrans_t 也由 <wctype.h> 使用，这里给出唯一定义。 */
typedef unsigned int wctype_t;
typedef unsigned int wctrans_t;

/* 与 musl 同形状的不透明状态；UTF-8 下保存未完成的序列。 */
typedef struct {
	unsigned int __count;
	unsigned int __value;
} mbstate_t;

#define WEOF ((wint_t)-1)
#define WCHAR_MIN 0
#define WCHAR_MAX 0x10ffff
#define WINT_MIN 0U
#define WINT_MAX 4294967295U

__BEGIN_DECLS

size_t wcslen(const wchar_t *);
size_t wcsnlen(const wchar_t *, size_t);
wchar_t *wcscpy(wchar_t *__restrict, const wchar_t *__restrict);
wchar_t *wcsncpy(wchar_t *__restrict, const wchar_t *__restrict, size_t);
wchar_t *wcscat(wchar_t *__restrict, const wchar_t *__restrict);
wchar_t *wcsncat(wchar_t *__restrict, const wchar_t *__restrict, size_t);
int wcscmp(const wchar_t *, const wchar_t *);
int wcsncmp(const wchar_t *, const wchar_t *, size_t);
int wcscasecmp(const wchar_t *, const wchar_t *);
int wcsncasecmp(const wchar_t *, const wchar_t *, size_t);
/* xlocale 变体（C locale，locale 参数忽略） */
int wcscoll_l(const wchar_t *, const wchar_t *, locale_t);
size_t wcsxfrm_l(wchar_t *__restrict, const wchar_t *__restrict, size_t,
    locale_t);
int iswctype_l(wint_t, wctype_t, locale_t);
int iswalpha_l(wint_t, locale_t);
int iswdigit_l(wint_t, locale_t);
int iswspace_l(wint_t, locale_t);
int iswprint_l(wint_t, locale_t);
int iswupper_l(wint_t, locale_t);
int iswlower_l(wint_t, locale_t);
int iswcntrl_l(wint_t, locale_t);
int iswpunct_l(wint_t, locale_t);
int iswxdigit_l(wint_t, locale_t);
int iswblank_l(wint_t, locale_t);
int iswgraph_l(wint_t, locale_t);
wint_t towlower_l(wint_t, locale_t);
wint_t towupper_l(wint_t, locale_t);
wchar_t *wcschr(const wchar_t *, wchar_t);
wchar_t *wcsrchr(const wchar_t *, wchar_t);
wchar_t *wcspbrk(const wchar_t *, const wchar_t *);
size_t wcsspn(const wchar_t *, const wchar_t *);
size_t wcscspn(const wchar_t *, const wchar_t *);
wchar_t *wcsstr(const wchar_t *, const wchar_t *);
wchar_t *wcstok(wchar_t *__restrict, const wchar_t *__restrict,
    wchar_t **__restrict);
wchar_t *wcsdup(const wchar_t *);
size_t wcslcat(wchar_t *, const wchar_t *, size_t);
size_t wcslcpy(wchar_t *, const wchar_t *, size_t);
int wcscoll(const wchar_t *, const wchar_t *);
size_t wcsxfrm(wchar_t *__restrict, const wchar_t *__restrict, size_t);

wchar_t *wmemchr(const wchar_t *, wchar_t, size_t);
int wmemcmp(const wchar_t *, const wchar_t *, size_t);
wchar_t *wmemcpy(wchar_t *__restrict, const wchar_t *__restrict, size_t);
wchar_t *wmemmove(wchar_t *, const wchar_t *, size_t);
wchar_t *wmemset(wchar_t *, wchar_t, size_t);

/* 字节↔宽字符（C locale：一字节一字符） */
wint_t btowc(int);
int wctob(wint_t);
int mbsinit(const mbstate_t *);
size_t mbrlen(const char *__restrict, size_t, mbstate_t *__restrict);
size_t mbrtowc(wchar_t *__restrict, const char *__restrict, size_t,
    mbstate_t *__restrict);
size_t wcrtomb(char *__restrict, wchar_t, mbstate_t *__restrict);
size_t mbsrtowcs(wchar_t *__restrict, const char **__restrict, size_t,
    mbstate_t *__restrict);
size_t wcsrtombs(char *__restrict, const wchar_t **__restrict, size_t,
    mbstate_t *__restrict);
size_t mbsnrtowcs(wchar_t *__restrict, const char **__restrict, size_t, size_t,
    mbstate_t *__restrict);
size_t wcsnrtombs(char *__restrict, const wchar_t **__restrict, size_t, size_t,
    mbstate_t *__restrict);
size_t mbstowcs(wchar_t *__restrict, const char *__restrict, size_t);
size_t wcstombs(char *__restrict, const wchar_t *__restrict, size_t);
int mbtowc(wchar_t *__restrict, const char *__restrict, size_t);
int wctomb(char *, wchar_t);
int mblen(const char *, size_t);

/* 宽字符数值转换（C locale 十进制） */
double wcstod(const wchar_t *__restrict, wchar_t **__restrict);
float wcstof(const wchar_t *__restrict, wchar_t **__restrict);
long double wcstold(const wchar_t *__restrict, wchar_t **__restrict);
long wcstol(const wchar_t *__restrict, wchar_t **__restrict, int);
unsigned long wcstoul(const wchar_t *__restrict, wchar_t **__restrict, int);
long long wcstoll(const wchar_t *__restrict, wchar_t **__restrict, int);
unsigned long long wcstoull(const wchar_t *__restrict, wchar_t **__restrict,
    int);

/* 终端显示宽度（ASCII：可打印 1，控制字符 -1） */
int wcwidth(wchar_t);
int wcswidth(const wchar_t *, size_t);

/* 时间格式化（locale.h 里的 strftime 的宽字符版本） */
size_t wcsftime(wchar_t *__restrict, size_t, const wchar_t *__restrict,
    const struct tm *__restrict);

/* 宽字符 stdio：libc++ 的 <cwchar>/宽流使用 */
int fwide(FILE *, int);
wint_t fgetwc(FILE *);
wint_t fputwc(wchar_t, FILE *);
wint_t getwc(FILE *);
wint_t putwc(wchar_t, FILE *);
wint_t getwchar(void);
wint_t putwchar(wchar_t);
wint_t ungetwc(wint_t, FILE *);
wchar_t *fgetws(wchar_t *__restrict, int, FILE *__restrict);
int fputws(const wchar_t *__restrict, FILE *__restrict);
int wprintf(const wchar_t *__restrict, ...);
int fwprintf(FILE *__restrict, const wchar_t *__restrict, ...);
int swprintf(wchar_t *__restrict, size_t, const wchar_t *__restrict, ...);
int vfwprintf(FILE *__restrict, const wchar_t *__restrict, va_list);
int vswprintf(wchar_t *__restrict, size_t, const wchar_t *__restrict, va_list);
int wscanf(const wchar_t *__restrict, ...);
int fwscanf(FILE *__restrict, const wchar_t *__restrict, ...);
int swscanf(const wchar_t *__restrict, const wchar_t *__restrict, ...);
int vwscanf(const wchar_t *__restrict, va_list);
int vfwscanf(FILE *__restrict, const wchar_t *__restrict, va_list);
int vswscanf(const wchar_t *__restrict, const wchar_t *__restrict, va_list);

__END_DECLS

#endif /* _FORMA_WCHAR_H */
