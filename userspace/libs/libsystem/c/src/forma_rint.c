/* FormaOS C 运行时：rint / rintf（按当前舍入模式取整，P4）。
 *
 * 为什么不用 msun/src/s_rint.c：那是"魔术数 + 2^52"实现，只对默认的
 * 就近舍入成立；FreeBSD 在 amd64 上用的是 i387 的 frndint 指令
 * （lib/msun/i387/s_rint.S），所以我们在这里用内联汇编做等价实现。
 *
 * frndint 作用于 x87 栈顶，遵循 x87 控制字的舍入模式；forma_fenv.c 的
 * fesetround() 同时写 x87 CW 与 MXCSR，因此 fegetround/fesetround 与这里的
 * 行为一致。输入是 double/float 时转换到 80 位是精确的，结果再取回也不引入误差。
 */
#include <math.h>

double rint(double x) {
	double r;
	__asm__ __volatile__("frndint" : "=t"(r) : "0"(x));
	return r;
}

float rintf(float x) {
	double r;
	__asm__ __volatile__("frndint" : "=t"(r) : "0"((double)x));
	return (float)r;
}
