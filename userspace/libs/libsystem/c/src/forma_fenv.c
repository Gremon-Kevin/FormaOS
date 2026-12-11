/* FormaOS C 运行时：<fenv.h> 实现（x86_64）。
 *
 * 舍入模式是真实生效的：x87 控制字（bits 10-11）与 MXCSR（bits 13-14）
 * 用同一套 0..3 编码，两个都写，标量 SSE 与 x87 运算都受影响。
 * 异常标志只记录、不真正触发 trap（避免把库函数调用变成 SIGFPE），但
 * 会同时读/写 x87 状态字与 MXCSR 的 sticky 位，见文件下半部分。
 */
#include <fenv.h>

static unsigned short read_x87_cw(void) {
	unsigned short cw;
	__asm__ __volatile__("fnstcw %0" : "=m"(cw));
	return cw;
}

static void write_x87_cw(unsigned short cw) {
	__asm__ __volatile__("fldcw %0" : : "m"(cw));
}

static unsigned int read_mxcsr(void) {
	unsigned int v;
	__asm__ __volatile__("stmxcsr %0" : "=m"(v));
	return v;
}

static void write_mxcsr(unsigned int v) {
	__asm__ __volatile__("ldmxcsr %0" : : "m"(v));
}

/* 前向声明：feholdexcept 在定义之前就要清标志。 */
static int pending_excepts;
static void write_hardware_excepts(int excepts, int values);

int fegetround(void) {
	/* MXCSR bits 13-14 与 C 的 FE_* 编号完全一致。 */
	return (int)((read_mxcsr() >> 13) & 3);
}

int fesetround(int mode) {
	if (mode < FE_TONEAREST || mode > FE_TOWARDZERO)
		return -1;
	unsigned int mx = read_mxcsr();
	mx = (mx & ~(3u << 13)) | ((unsigned int)mode << 13);
	write_mxcsr(mx);
	unsigned short cw = read_x87_cw();
	cw = (unsigned short)((cw & ~(3u << 10)) | ((unsigned int)mode << 10));
	write_x87_cw(cw);
	return 0;
}

int fegetenv(fenv_t *env) {
	if (env == 0)
		return -1;
	env->__x87_cw = read_x87_cw();
	env->__mxcsr = read_mxcsr();
	return 0;
}

int fesetenv(const fenv_t *env) {
	if (env == 0)
		return -1;
	if (env == FE_DFL_ENV) {
		write_mxcsr(0x1f80u); /* 默认：屏蔽全部异常，就近舍入 */
		write_x87_cw(0x037fu);
		return 0;
	}
	write_x87_cw(env->__x87_cw);
	write_mxcsr(env->__mxcsr);
	return 0;
}

int feholdexcept(fenv_t *env) {
	if (fegetenv(env) != 0)
		return -1;
	/* 清标志 + 屏蔽全部异常（C99 要求"不陷入"），舍入模式保持不变。 */
	write_hardware_excepts(FE_ALL_EXCEPT, 0);
	pending_excepts = 0;
	unsigned int mx = read_mxcsr();
	mx |= 0x1f80u;
	write_mxcsr(mx);
	return 0;
}

int feupdateenv(const fenv_t *env) {
	/* 先记住当前已经发生的异常，恢复环境后再补报（C99 feupdateenv）。 */
	int raised = fetestexcept(FE_ALL_EXCEPT);
	if (fesetenv(env) != 0)
		return -1;
	if (raised != 0)
		feraiseexcept(raised);
	return 0;
}

/* ---------------- 异常标志 ----------------
 *
 * 两个来源都要看：
 *   - x87 状态字 bit 0..5 与 C 的 FE_* 编号完全一致；
 *   - MXCSR 的 sticky 位在 bit 7..12（顺序相同）。
 * 整数转换溢出（cvttsd2si）只会置 MXCSR 的 invalid 位，所以 msun 的
 * lrint/lround 用 feholdexcept + fetestexcept(FE_INVALID) 检测溢出的写法
 * 依赖这里真的读硬件标志。
 */

static int hardware_excepts(void) {
	unsigned short sw;
	__asm__ __volatile__("fnstsw %0" : "=am"(sw));
	unsigned int mx = read_mxcsr();
	return (int)(sw & 0x3f) | (int)((mx >> 7) & 0x3f);
}

static void write_hardware_excepts(int excepts, int values) {
	unsigned int mx = read_mxcsr();
	unsigned int mask = ((unsigned int)excepts & 0x3f) << 7;
	mx = (mx & ~mask) | (((unsigned int)values << 7) & mask);
	write_mxcsr(mx);
}

int feclearexcept(int excepts) {
	pending_excepts &= ~excepts;
	write_hardware_excepts(excepts, 0);
	return 0;
}

int fegetexceptflag(fexcept_t *flagp, int excepts) {
	if (flagp == 0)
		return -1;
	*flagp = (fexcept_t)((pending_excepts | hardware_excepts()) & excepts);
	return 0;
}

int fesetexceptflag(const fexcept_t *flagp, int excepts) {
	if (flagp == 0)
		return -1;
	pending_excepts = (pending_excepts & ~excepts) | (*flagp & excepts);
	write_hardware_excepts(excepts, *flagp);
	return 0;
}

int feraiseexcept(int excepts) {
	pending_excepts |= excepts;
	write_hardware_excepts(excepts, excepts);
	return 0;
}

int fetestexcept(int excepts) {
	return (pending_excepts | hardware_excepts()) & excepts;
}
