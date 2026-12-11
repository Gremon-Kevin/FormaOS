/* FormaOS C 运行时：strtod / strtof / strtold。
 *
 * 实现来源：llvm-libc 的 `__support/str_to_float.h`（Apache-2.0 WITH
 * LLVM-exception，libc++ 的 <charconv> 也用它）。它在十进制/十六进制
 * 解析后做**正确舍入**，包括 x86 的 80 位 long double；这正是我们原先
 * 自写解析器最薄弱的地方（只有 ~19 位有效数字 + 10 的幂缩放）。
 *
 * 单一实现原则：这里只做 C ABI 适配，不再保留第二份自写数字解析器。
 * 后端见 c/src/forma_strto_float.cpp。
 *
 * LC_NUMERIC：当前 locale 的小数点是逗号时（de/fr/ru…），把数字前缀里的
 * 一个分隔符换成 '.' 再交给后端。只处理单字节分隔符（本仓库的 locale
 * 都是 ',' 或 '.'）。
 */
#include <errno.h>
#include <langinfo.h>
#include <stdlib.h>
#include <string.h>

/* 返回 libc 的 error（0 或 ERANGE），并通过 *out / *used 输出结果与
 * 从字符串起始算起的已消费字节数。 */
int __forma_strtod_c(const char *s, double *out, long *used);
int __forma_strtof_c(const char *s, float *out, long *used);
int __forma_strtold_c(const char *s, long double *out, long *used);

static int ascii_space(char c) {
	return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' ||
	       c == '\f';
}

/* 若 locale 小数点是单字节且不是 '.'，把 "[-]digits<radix>" 里的 radix
 * 换成 '.'。返回可交给后端的输入；*translated 表示用了 tmp。 */
static const char *locale_input(const char *s, char *tmp, size_t cap,
    int *translated) {
	*translated = 0;
	const char *radix = nl_langinfo(RADIXCHAR);
	if (radix[0] == '\0' || radix[1] != '\0' || radix[0] == '.')
		return s;
	size_t i = 0;
	while (ascii_space(s[i]))
		i++;
	if (s[i] == '+' || s[i] == '-')
		i++;
	size_t digits = 0;
	while (s[i] >= '0' && s[i] <= '9') {
		i++;
		digits++;
	}
	if (digits == 0 || s[i] != radix[0])
		return s;
	size_t n = 0;
	while (s[n] != '\0' && n + 1 < cap)
		n++;
	memcpy(tmp, s, n);
	tmp[n] = '\0';
	tmp[i] = '.';
	*translated = 1;
	return tmp;
}

double strtod(const char *__restrict s, char **__restrict end) {
	char tmp[256];
	int translated;
	const char *in = locale_input(s, tmp, sizeof(tmp), &translated);
	double v = 0.0;
	long used = 0;
	(void)__forma_strtod_c(in, &v, &used);
	if (end != 0)
		*end = (char *)(s + used);
	(void)translated;
	return v;
}

float strtof(const char *__restrict s, char **__restrict end) {
	char tmp[256];
	int translated;
	const char *in = locale_input(s, tmp, sizeof(tmp), &translated);
	float v = 0.0f;
	long used = 0;
	(void)__forma_strtof_c(in, &v, &used);
	if (end != 0)
		*end = (char *)(s + used);
	(void)translated;
	return v;
}

long double strtold(const char *__restrict s, char **__restrict end) {
	char tmp[256];
	int translated;
	const char *in = locale_input(s, tmp, sizeof(tmp), &translated);
	long double v = 0.0L;
	long used = 0;
	(void)__forma_strtold_c(in, &v, &used);
	if (end != 0)
		*end = (char *)(s + used);
	(void)translated;
	return v;
}
