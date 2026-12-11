/* FormaOS C 运行时：<stdio.h>（P1/P2）。
 *
 * FILE 是 FormaOS 自己的实现（见 docs/design-proposals/0010-c-runtime-bsd.md）：
 * 不搬 FreeBSD 的 stdio，因为它依赖 xlocale/rune/dtoa 整套机器，而那些
 * 数据表在 P3 之前不引入。对外语义按 C11/POSIX 对齐，行为由 cstdiotest 锁定。
 *
 * __sFILE 布局版本 v1：**字段只允许尾部追加**（0010 §8 的 ABI 约束）。
 */
#ifndef _FORMA_STDIO_H
#define _FORMA_STDIO_H

#include <stddef.h>
#include <stdarg.h>
#include <sys/types.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

typedef struct __sFILE FILE;
/* fpos_t：与 libsystem 的 off_t 同宽（64 位），可直接转 fseeko。 */
typedef long fpos_t;

/* 内部标志位（名字沿用 FreeBSD，便于阅读；数值是 FormaOS 自己的）。 */
#define __SLBF 0x0001 /* line buffered */
#define __SNBF 0x0002 /* unbuffered */
#define __SRD 0x0004  /* readable */
#define __SWR 0x0008  /* writable */
#define __SRW 0x0010  /* read+write */
#define __SEOF 0x0020 /* end-of-file seen */
#define __SERR 0x0040 /* error seen */
#define __SMBF 0x0080 /* buffer owned by us (malloc'd on open) */
#define __SAPP 0x0100 /* append mode */
#define __SSTR 0x0200 /* string stream (sprintf/snprintf) */

struct __sFILE {
	int _fd;             /* underlying descriptor, -1 when detached */
	int _flags;          /* __S* bits above */
	int _unget;          /* pushback byte, -1 when none */
	unsigned char *_buf; /* buffer base */
	size_t _cap;         /* buffer capacity in bytes */
	size_t _len;         /* valid bytes in buffer */
	size_t _pos;         /* current index inside _buf */
	off_t _base;         /* file offset corresponding to _buf[0] */
	int _owns;           /* _buf was malloc'd by us (free on close) */
	int _last;           /* 0 none, 1 last op was read, 2 last op was write */
};

extern FILE *stdin;
extern FILE *stdout;
extern FILE *stderr;

#ifndef EOF
#define EOF (-1)
#endif

#ifndef BUFSIZ
#define BUFSIZ 1024
#endif

#ifndef SEEK_SET
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#endif

/* setvbuf 的模式 */
#define _IOFBF 0
#define _IOLBF 1
#define _IONBF 2

/* tmpnam/mkstemp 家族 */
char *mktemp(char *);
int mkstemp(char *);
char *mkdtemp(char *);
char *tmpnam(char *);
#define L_tmpnam 64
#define TMP_MAX 308915776
#define P_tmpdir "/tmp"

FILE *fopen(const char *__restrict, const char *__restrict);
FILE *fdopen(int, const char *);
FILE *freopen(const char *__restrict, const char *__restrict,
    FILE *__restrict);
int fclose(FILE *);
int fflush(FILE *);
size_t fread(void *__restrict, size_t, size_t, FILE *__restrict);
size_t fwrite(const void *__restrict, size_t, size_t, FILE *__restrict);
int fgetc(FILE *);
int getc(FILE *);
int getchar(void);
int fputc(int, FILE *);
int putc(int, FILE *);
int putchar(int);
char *fgets(char *__restrict, int, FILE *__restrict);
int fputs(const char *__restrict, FILE *__restrict);
int puts(const char *);
int ungetc(int, FILE *);
int feof(FILE *);
int ferror(FILE *);
void clearerr(FILE *);
int fileno(FILE *);
int fseek(FILE *, long, int);
long ftell(FILE *);
int fseeko(FILE *, off_t, int);
off_t ftello(FILE *);
int fgetpos(FILE *__restrict, fpos_t *__restrict);
int fsetpos(FILE *, const fpos_t *);
FILE *tmpfile(void);
char *tmpnam(char *);
int getw(FILE *);
int putw(int, FILE *);
void rewind(FILE *);
void setbuf(FILE *__restrict, char *__restrict);
int setvbuf(FILE *__restrict, char *__restrict, int, size_t);
void perror(const char *);
/* C 标准文件操作：remove 走 unlink/rmdir；rename 复用 libsystem 的实现。
 * 必须声明：libc++ 的 <cstdio> 会 `using ::remove`，缺了会和 std::remove
 * （<algorithm>）冲突。 */
int remove(const char *);
int rename(const char *__restrict, const char *__restrict);

/* 输入：只实现 vsscanf/sscanf 的常用转换（见 c/src/forma_scanf.c）。
 * libc++ 的 locale 兼容层会引用 vsscanf。 */
int sscanf(const char *__restrict, const char *__restrict, ...)
    __scanflike(2, 3);
int vsscanf(const char *__restrict, const char *__restrict, va_list)
    __scanflike(2, 0);
int scanf(const char *__restrict, ...) __scanflike(1, 2);
int fscanf(FILE *__restrict, const char *__restrict, ...) __scanflike(2, 3);
int vscanf(const char *__restrict, va_list) __scanflike(1, 0);
int vfscanf(FILE *__restrict, const char *__restrict, va_list) __scanflike(2, 0);

int printf(const char *__restrict, ...) __printflike(1, 2);
int fprintf(FILE *__restrict, const char *__restrict, ...) __printflike(2, 3);
int sprintf(char *__restrict, const char *__restrict, ...) __printflike(2, 3);
int snprintf(char *__restrict, size_t, const char *__restrict, ...)
    __printflike(3, 4);
int vprintf(const char *__restrict, va_list) __printflike(1, 0);
int vfprintf(FILE *__restrict, const char *__restrict, va_list)
    __printflike(2, 0);
int vsprintf(char *__restrict, const char *__restrict, va_list)
    __printflike(2, 0);
int vsnprintf(char *__restrict, size_t, const char *__restrict, va_list)
    __printflike(3, 0);
int dprintf(int, const char *__restrict, ...) __printflike(2, 3);
int vdprintf(int, const char *__restrict, va_list) __printflike(2, 0);
int asprintf(char **__restrict, const char *__restrict, ...) __printflike(2, 3);
int vasprintf(char **__restrict, const char *__restrict, va_list)
    __printflike(2, 0);

__END_DECLS

#endif /* _FORMA_STDIO_H */
