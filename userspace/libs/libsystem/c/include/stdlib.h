/* FormaOS C 运行时：<stdlib.h>
 *
 * 声明覆盖 C11 + libc++ 头文件需要的子集；未实现的函数只是声明，
 * 被调用时由链接器报错（P1/P2 补齐实现）。
 */
#ifndef _FORMA_STDLIB_H
#define _FORMA_STDLIB_H

#include <stddef.h>
#include <locale.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

typedef struct { int quot; int rem; } div_t;
typedef struct { long quot; long rem; } ldiv_t;
typedef struct { long long quot; long long rem; } lldiv_t;

void *malloc(size_t);
void *calloc(size_t, size_t);
void *realloc(void *, size_t);
void *reallocarray(void *, size_t, size_t);
void free(void *);
void *aligned_alloc(size_t, size_t);
int posix_memalign(void **, size_t, size_t);

void exit(int) __dead2;
void _Exit(int) __dead2;
void abort(void) __dead2;
int atexit(void (*)(void));
int at_quick_exit(void (*)(void));

int abs(int);
long labs(long);
long long llabs(long long);
div_t div(int, int);
ldiv_t ldiv(long, long);
lldiv_t lldiv(long long, long long);

int atoi(const char *);
long atol(const char *);
long long atoll(const char *);
long strtol(const char *__restrict, char **__restrict, int);
unsigned long strtoul(const char *__restrict, char **__restrict, int);
long long strtoll(const char *__restrict, char **__restrict, int);
unsigned long long strtoull(const char *__restrict, char **__restrict, int);
double strtod(const char *__restrict, char **__restrict);
float strtof(const char *__restrict, char **__restrict);
long double strtold(const char *__restrict, char **__restrict);

/* C99 把多字节转换也声明在 <stdlib.h>（实现在 forma_wchar.c）。 */
int mblen(const char *, size_t);
int mbtowc(wchar_t *__restrict, const char *__restrict, size_t);
int wctomb(char *, wchar_t);
size_t mbstowcs(wchar_t *__restrict, const char *__restrict, size_t);
size_t wcstombs(char *__restrict, const wchar_t *__restrict, size_t);

/* POSIX 2008 xlocale 变体（只有 C locale，locale 参数被忽略）。 */
long strtol_l(const char *__restrict, char **__restrict, int, locale_t);
unsigned long strtoul_l(const char *__restrict, char **__restrict, int,
    locale_t);
long long strtoll_l(const char *__restrict, char **__restrict, int, locale_t);
unsigned long long strtoull_l(const char *__restrict, char **__restrict, int,
    locale_t);
double strtod_l(const char *__restrict, char **__restrict, locale_t);
float strtof_l(const char *__restrict, char **__restrict, locale_t);
long double strtold_l(const char *__restrict, char **__restrict, locale_t);
double strtod(const char *__restrict, char **__restrict);
float strtof(const char *__restrict, char **__restrict);
long double strtold(const char *__restrict, char **__restrict);

void qsort(void *, size_t, size_t, int (*)(const void *, const void *));
void *bsearch(const void *, const void *, size_t, size_t,
    int (*)(const void *, const void *));

char *getenv(const char *);
char *secure_getenv(const char *);
/* POSIX 环境操作（实现见 libsystem/src/impl_x86_64.rs）。 */
int setenv(const char *, const char *, int);
int unsetenv(const char *);
int system(const char *);

/* C locale 下多字节编码是"一字节一字符"；C.UTF-8 下是 UTF-8（1..4 字节）。
 * 运行时由 setlocale/uselocale 切换（见 forma_locale.c）。 */
int __formaos_mb_cur_max(void);
#define MB_CUR_MAX (__formaos_mb_cur_max())

#define RAND_MAX 2147483647
int rand(void);
void srand(unsigned int);

__END_DECLS

#endif /* _FORMA_STDLIB_H */
