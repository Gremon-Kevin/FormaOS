/* FormaOS C 运行时：<math.h>。
 *
 * 实现来源（P4）：
 *   - double/float 主体：third_party/freebsd/msun（fdlibm，SunPro 宽松许可）；
 *   - exp/log/log2/log10/pow/exp2/floor/ceil/trunc/round 的 double 版由
 *     libsystem 的 Rust 侧提供（与内核/用户态共用），因此这里不再重复；
 *   - long double：上游 `__weak_reference(f, fl)` 弱别名 + ld80 源码，
 *     少数没有 80 位实现的（expl/logl/log10l/log2l/powl/exp2l/tgammal）
 *     是 c/src/forma_ldouble.c 里的 double 中转降级版（已知限制）。
 *
 * 声明面只覆盖**确实存在实现**的符号：多余声明会在调用点变成链接错误。
 */
#ifndef _FORMA_MATH_H
#define _FORMA_MATH_H

#include <sys/cdefs.h>

#define FP_NAN 0
#define FP_INFINITE 1
#define FP_ZERO 2
#define FP_SUBNORMAL 3
#define FP_NORMAL 4

/* ilogb/logb 的特殊返回值（与 glibc 一致）。 */
#define FP_ILOGB0 (-2147483647 - 1)
#define FP_ILOGBNAN 2147483647

#define HUGE_VAL __builtin_huge_val()
#define HUGE_VALF __builtin_huge_valf()
#define HUGE_VALL __builtin_huge_vall()
#define INFINITY __builtin_inff()
#define NAN __builtin_nanf("")

#define M_E 2.7182818284590452354
#define M_LOG2E 1.4426950408889634074
#define M_LOG10E 0.43429448190325182765
#define M_LN2 0.69314718055994530942
#define M_LN10 2.30258509299404568402
#define M_PI 3.14159265358979323846
#define M_PI_2 1.57079632679489661923
#define M_PI_4 0.78539816339744830962
#define M_1_PI 0.31830988618379067154
#define M_2_PI 0.63661977236758134308
#define M_2_SQRTPI 1.12837916709551257390
#define M_SQRT2 1.41421356237309504880
#define M_SQRT1_2 0.70710678118654752440

#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
/* BSD 的旧拼写：`isnanf` 在 msun 里是真实函数（s_isnan.c 的弱别名），
 * 上游代码会写 `(isnanf)(x)`，函数式宏在这里不展开，所以必须是函数。 */
#define isinff(x) __builtin_isinf(x)
#define isnormal(x) __builtin_isnormal(x)
#define issignaling(x) 0
#define isgreater(x, y) __builtin_isgreater((x), (y))
#define isgreaterequal(x, y) __builtin_isgreaterequal((x), (y))
#define isless(x, y) __builtin_isless((x), (y))
#define islessequal(x, y) __builtin_islessequal((x), (y))
#define islessgreater(x, y) __builtin_islessgreater((x), (y))
#define isunordered(x, y) __builtin_isunordered((x), (y))
#define signbit(x) __builtin_signbit(x)
#define fpclassify(x) __builtin_fpclassify(FP_NAN, FP_INFINITE, FP_NORMAL, FP_SUBNORMAL, FP_ZERO, (x))

__BEGIN_DECLS

/* FreeBSD msun 用这两个"最宽/最窄"的浮点别名；C99 公共别名同义。 */
typedef double __double_t;
typedef float __float_t;
typedef double double_t;
typedef float float_t;

/* ---------------- double ---------------- */

double acos(double);
double acosh(double);
double asin(double);
double asinh(double);
double atan(double);
double atan2(double, double);
double atanh(double);
double cbrt(double);
double ceil(double);
double copysign(double, double);
double cos(double);
double cosh(double);
double erf(double);
double erfc(double);
double exp(double);
double exp2(double);
double expm1(double);
double fabs(double);
double fdim(double, double);
double floor(double);
double fma(double, double, double);
double fmax(double, double);
double fmin(double, double);
double fmod(double, double);
double frexp(double, int *);
double gamma(double);
double gamma_r(double, int *);
double hypot(double, double);
int ilogb(double);
double ldexp(double, int);
double lgamma(double);
double lgamma_r(double, int *);
double log(double);
double log10(double);
double log1p(double);
double log2(double);
double logb(double);
long lrint(double);
long long llrint(double);
long lround(double);
long long llround(double);
double modf(double, double *);
double nan(const char *);
double nearbyint(double);
double nextafter(double, double);
double nexttoward(double, long double);
double pow(double, double);
double remainder(double, double);
double remquo(double, double, int *);
double rint(double);
double round(double);
double scalbln(double, long);
double scalbn(double, int);
/* 历史 BSD/XSI 接口（significand 依赖它）。 */
double scalb(double, double);
float scalbf(float, float);

/* BSD 兼容：finite() 是 isfinite() 的函数形式（e_scalb.c 等在用）。 */
int finite(double);
int finitef(float);
/* 同理：isnanf 是 s_isnan.c 提供的真实函数。 */
int isnanf(float);
/* lgamma/lgamma_r 的符号输出（s_signgam.c 定义）。 */
extern int signgam;

/* GNU 扩展：一次算 sin/cos（k_exp.c 的大参数路径在用）。 */
void sincos(double, double *, double *);
void sincosf(float, float *, float *);
double significand(double);
/* C23 的"按 π 归一"三角函数（b_tgamma.c 的负半轴反射在用）。 */
double sinpi(double);
double cospi(double);double sin(double);
double sinh(double);
double sqrt(double);
double tan(double);
double tanh(double);
double tgamma(double);
double trunc(double);

/* ---------------- float ---------------- */

float acosf(float);
float acoshf(float);
float asinf(float);
float asinhf(float);
float atanf(float);
float atan2f(float, float);
float atanhf(float);
float cbrtf(float);
float ceilf(float);
float copysignf(float, float);
float cosf(float);
float coshf(float);
float erfcf(float);
float erff(float);
float expf(float);
float exp2f(float);
float expm1f(float);
float fabsf(float);
float fdimf(float, float);
float floorf(float);
float fmaf(float, float, float);
float fmaxf(float, float);
float fminf(float, float);
float fmodf(float, float);
float frexpf(float, int *);
float gammaf(float);
float gammaf_r(float, int *);
float hypotf(float, float);
int ilogbf(float);
float ldexpf(float, int);
float lgammaf(float);
float lgammaf_r(float, int *);
float logf(float);
float log10f(float);
float log1pf(float);
float log2f(float);
float logbf(float);
long lrintf(float);
long long llrintf(float);
long lroundf(float);
long long llroundf(float);
float modff(float, float *);
float nanf(const char *);
float nearbyintf(float);
float nextafterf(float, float);
float powf(float, float);
float remainderf(float, float);
float remquof(float, float, int *);
float rintf(float);
float roundf(float);
float scalblnf(float, long);
float scalbnf(float, int);
float significandf(float);
float sinf(float);
float sinhf(float);
float sqrtf(float);
float tanf(float);
float tanhf(float);
float tgammaf(float);
float truncf(float);

/* ---------------- long double ---------------- */

long double acosl(long double);
long double acoshl(long double);
long double asinl(long double);
long double asinhl(long double);
long double atanl(long double);
long double atan2l(long double, long double);
long double atanhl(long double);
long double cbrtl(long double);
long double ceill(long double);
long double copysignl(long double, long double);
long double cosl(long double);
long double coshl(long double);
long double erfcl(long double);
long double erfl(long double);
long double expl(long double);
long double exp2l(long double);
long double expm1l(long double);
long double fabsl(long double);
long double fdiml(long double, long double);
long double floorl(long double);
long double fmal(long double, long double, long double);
long double fmaxl(long double, long double);
long double fminl(long double, long double);
long double fmodl(long double, long double);
long double frexpl(long double, int *);
long double hypotl(long double, long double);
int ilogbl(long double);
long double ldexpl(long double, int);
long double lgammal(long double);
long double lgammal_r(long double, int *);
long double logl(long double);
long double log10l(long double);
long double log1pl(long double);
long double log2l(long double);
long double logbl(long double);
long lrintl(long double);
long long llrintl(long double);
long lroundl(long double);
long long llroundl(long double);
long double modfl(long double, long double *);
long double nanl(const char *);
long double nearbyintl(long double);
long double nextafterl(long double, long double);
long double nexttowardl(long double, long double);
long double powl(long double, long double);
long double remainderl(long double, long double);
long double remquol(long double, long double, int *);
long double rintl(long double);
long double roundl(long double);
long double scalblnl(long double, long);
long double scalbnl(long double, int);
long double sinl(long double);
long double sinhl(long double);
long double sqrtl(long double);
long double tanl(long double);
long double tanhl(long double);
long double tgammal(long double);
long double truncl(long double);

__END_DECLS

#endif /* _FORMA_MATH_H */
