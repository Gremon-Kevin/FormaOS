/* FormaOS C 运行时：long double 数学函数（P4）。
 *
 * 设计决定（见 docs/design-proposals/0010 §10.4）：本期 P4 只移植 msun 的
 * **double + float** 实现。x86 的 long double 是 80 位扩展精度，上游对应
 * 实现分散在 lib/msun/ld80（invtrig.c、k_sinl.c、b_expl.c…）与 i387 汇编里，
 * 不在本次范围内。
 *
 * 为了让 <cmath> 与既有 C 代码能完整链接，这里给出 long double 的**经 double
 * 中转**实现：返回值精度等价于 double，且超出 double 范围（例如 exp(2000.0L)、
 * pow 结果 > DBL_MAX）会得到 inf。这是明确记录的已知限制，不是隐藏缺陷；
 * 后续如需 80 位精度，应整体替换为上游 ld80 源码，而不是在这里逐函数打补丁。
 *
 * 上游已经用通用 C（s_fabsl.c / s_ceill.c / s_roundl.c / s_truncl.c /
 * s_lrintl.c / s_scalbln.c / s_fdim.c / s_nearbyint.c）提供的符号**不在这里
 * 重复定义**，否则链接期会 duplicate symbol：
 *   fabsl ceill floorl truncl roundl nearbyintl fdiml scalblnl
 *   lrintl llrintl lroundl llroundl
 * 但上游的 rintl 只在 `LDBL_MANT_DIG == 53` 时才是 rint 的弱别名，x86 上
 * 没有实现（nearbyintl 会调用它），所以 rintl 由这里补。
 */
#include <math.h>

#define WRAP1(name, base)                    \
	long double name(long double x) {    \
		return (long double)base((double)x); \
	}

#define WRAP2(name, base)                                   \
	long double name(long double x, long double y) {    \
		return (long double)base((double)x, (double)y); \
	}

WRAP1(acosl, acos)
WRAP1(acoshl, acosh)
WRAP1(asinl, asin)
WRAP1(asinhl, asinh)
WRAP1(atanl, atan)
WRAP1(atanhl, atanh)
WRAP1(cbrtl, cbrt)
WRAP1(cosl, cos)
WRAP1(coshl, cosh)
WRAP1(erfcl, erfc)
WRAP1(erfl, erf)
WRAP1(expl, exp)
WRAP1(exp2l, exp2)
WRAP1(expm1l, expm1)
WRAP1(lgammal, lgamma)
WRAP1(logl, log)
WRAP1(log10l, log10)
WRAP1(log1pl, log1p)
WRAP1(log2l, log2)
WRAP1(logbl, logb)
WRAP1(sinl, sin)
WRAP1(sinhl, sinh)
WRAP1(sqrtl, sqrt)
WRAP1(tanl, tan)
WRAP1(tanhl, tanh)
WRAP1(tgammal, tgamma)

WRAP2(atan2l, atan2)
WRAP2(copysignl, copysign)
WRAP2(fmaxl, fmax)
WRAP2(fminl, fmin)
WRAP2(fmodl, fmod)
WRAP2(hypotl, hypot)
WRAP2(remainderl, remainder)
WRAP2(nextafterl, nextafter)
WRAP2(nexttowardl, nextafter)
WRAP2(powl, pow)

long double fmal(long double x, long double y, long double z) {
	return (long double)fma((double)x, (double)y, (double)z);
}

long double rintl(long double x) { return (long double)rint((double)x); }

double nexttoward(double x, long double y) {
	return nextafter(x, (double)y);
}

long double frexpl(long double x, int *exp) {
	return (long double)frexp((double)x, exp);
}

long double ldexpl(long double x, int n) {
	return (long double)ldexp((double)x, n);
}

long double scalbnl(long double x, int n) {
	return (long double)scalbn((double)x, n);
}

long double modfl(long double x, long double *iptr) {
	double ip = 0.0;
	double fp = modf((double)x, &ip);
	if (iptr != 0)
		*iptr = (long double)ip;
	return (long double)fp;
}

long double remquol(long double x, long double y, int *quo) {
	return (long double)remquo((double)x, (double)y, quo);
}

long double lgammal_r(long double x, int *sign) {
	return (long double)lgamma_r((double)x, sign);
}

int ilogbl(long double x) { return ilogb((double)x); }

long double nanl(const char *s) {
	(void)s;
	return (long double)nan("");
}
