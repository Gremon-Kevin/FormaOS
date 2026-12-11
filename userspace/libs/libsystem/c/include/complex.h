/* FormaOS C 运行时：<complex.h>（C99 复数的最小可用面）。
 *
 * 只有 msun 的 k_exp.c / k_expf.c（为 cosh/sinh 的大参数路径计算
 * exp(x)·(cos y + i sin y)）需要它。这里用 clang 内建实现 creal/cimag/conj
 * 与 CMPLX，避免为复数引入完整的 libm 复数函数族。
 */
#ifndef _FORMA_COMPLEX_H
#define _FORMA_COMPLEX_H

#include <sys/cdefs.h>

#define complex _Complex
#define _Complex_I (__extension__ 1.0iF)
#define I _Complex_I

#define creal(z) __builtin_creal(z)
#define cimag(z) __builtin_cimag(z)
#define crealf(z) __builtin_crealf(z)
#define cimagf(z) __builtin_cimagf(z)
#define creall(z) __builtin_creall(z)
#define cimagl(z) __builtin_cimagl(z)
#define conj(z) __builtin_conj(z)
#define conjf(z) __builtin_conjf(z)

#define CMPLX(x, y) __builtin_complex((double)(x), (double)(y))
#define CMPLXF(x, y) __builtin_complex((float)(x), (float)(y))
#define CMPLXL(x, y) __builtin_complex((long double)(x), (long double)(y))

#endif /* _FORMA_COMPLEX_H */
