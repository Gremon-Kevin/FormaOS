/* FormaOS C 运行时：<fenv.h>（舍入模式 + 异常标志，x86_64 SSE/x87）。
 *
 * 说明：舍入模式是真实实现（同时设置 x87 CW 与 MXCSR）；异常标志
 * （feraiseexcept/fetestexcept/feclearexcept）目前是"只记录不触发"的
 * 简化实现——P4 的 msun 只把它们用于 fma 的 INEXACT/UNDERFLOW 报告。
 */
#ifndef _FORMA_FENV_H
#define _FORMA_FENV_H

#include <sys/cdefs.h>

__BEGIN_DECLS

typedef struct {
	unsigned short __x87_cw;
	unsigned int __mxcsr;
} fenv_t;

typedef unsigned short fexcept_t;

/* 异常位（x86 编码） */
#define FE_INVALID 0x01
#define FE_DENORMAL 0x02
#define FE_DIVBYZERO 0x04
#define FE_OVERFLOW 0x08
#define FE_UNDERFLOW 0x10
#define FE_INEXACT 0x20
#define FE_ALL_EXCEPT 0x3f

/* 舍入模式（C 标准编号，与 x86 的 0..3 一致） */
#define FE_TONEAREST 0
#define FE_DOWNWARD 1
#define FE_UPWARD 2
#define FE_TOWARDZERO 3

#define FE_DFL_ENV ((const fenv_t *)-1)

int fegetround(void);
int fesetround(int);
int fegetenv(fenv_t *);
int fesetenv(const fenv_t *);
int feholdexcept(fenv_t *);
int feupdateenv(const fenv_t *);
int feclearexcept(int);
int fegetexceptflag(fexcept_t *, int);
int fesetexceptflag(const fexcept_t *, int);
int feraiseexcept(int);
int fetestexcept(int);

__END_DECLS

#endif /* _FORMA_FENV_H */
