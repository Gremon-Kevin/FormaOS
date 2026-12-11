/* mathimpl.h —— FreeBSD lib/msun/bsdsrc 的私有接口，按需重写。
 *
 * 上游同文件是 BSD-4-Clause（含广告条款）。这里不复制其正文，只给出 b_exp.c
 * / b_log.c / b_tgamma.c 真正需要的**接口**（一个二元结构体、两个内部函数、
 * 一个截断辅助），声明与行为与上游一致，从而保持第三方源码原样可编译，
 * 又不把广告条款带进本仓库。
 */
#ifndef _FORMA_BSDCOMPAT_MATHIMPL_H
#define _FORMA_BSDCOMPAT_MATHIMPL_H

#include <math.h>
#include <stdint.h>

#include "math_private.h"

/* 把尾数低 27 位置零（把 double 粗化成约 26 位有效数字）。 */
static __inline void _b_trunc(volatile double *dp) {
	uint32_t lw;
	GET_LOW_WORD(lw, *dp);
	SET_LOW_WORD(*dp, lw & 0xf8000000u);
}
#define TRUNC(d) (_b_trunc(&(d)))

struct Double {
	double a;
	double b;
};

/* bsdsrc 内部的双精度拆分运算（b_exp.c / b_log.c 提供）。 */
double __exp__D(double, double);
struct Double __log__D(double);

#endif /* _FORMA_BSDCOMPAT_MATHIMPL_H */
