/* FormaOS C 运行时：有符号 128 位除法（libgcc/compiler_builtins 只导出了
 * 无符号的 __udivti3/__umodti3，而 libc++ 的 <charconv>/<filesystem> 用
 * __int128 时会引用 __divti3/__modti3）。
 *
 * 实现方式：取绝对值后转调 libsystem 已有的 __udivti3/__umodti3，再补符号。
 * 这样不复制 128 位长除法算法（数学实现只有一份）。
 */
#include <stdint.h>

typedef __int128 i128;
typedef unsigned __int128 u128;

extern u128 __udivti3(u128, u128);
extern u128 __umodti3(u128, u128);

static u128 abs128(i128 v) { return v < 0 ? (u128)0 - (u128)v : (u128)v; }

i128 __divti3(i128 a, i128 b) {
	int neg = (a < 0) != (b < 0);
	u128 q = __udivti3(abs128(a), abs128(b));
	return neg ? -(i128)q : (i128)q;
}

i128 __modti3(i128 a, i128 b) {
	int neg = a < 0;
	u128 r = __umodti3(abs128(a), abs128(b));
	return neg ? -(i128)r : (i128)r;
}
