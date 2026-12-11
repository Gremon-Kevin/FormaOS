/* FormaOS C 运行时：double → 十进制数字（printf 的 %f/%e/%g 后端）。
 *
 * 为什么自己写：FreeBSD 走 __dtoa（gdtoa 一整套 bigint + locale 表），
 * 为了 P1 就把 ~4k 行机器搬进来不划算；而 printf 的 %f/%e/%g 只需要
 * "正确舍入的十进制展开"，这里有确定的算法：
 *
 *   v = m * 2^e  （m 为 53 位整数尾数）
 *   e >= 0 : 值 = m<<e            -> 十进制点位置 = 位数
 *   e <  0 : 值 = (m * 5^-e) / 10^-e -> 点位置 = 位数 - (-e)
 *
 * 用 base-1e9 大整数做乘 2/乘 5，精确、无误差累积；再按"保留 n 位有效
 * 数字"做半偶舍入。精度上限 MAX_PREC（输出长度受控）。
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIG_LIMBS 1400 /* 1400 * 9 = 12600 位十进制，覆盖 5^16445 (~11500 位) */
#define BIG_BASE 1000000000u
#define MAX_PREC 512

typedef struct {
	uint32_t limb[BIG_LIMBS];
	int n; /* 有效 limb 数；n == 0 表示 0 */
} bigint;

static void big_set_u64(bigint *b, uint64_t v) {
	b->n = 0;
	while (v != 0) {
		b->limb[b->n++] = (uint32_t)(v % BIG_BASE);
		v /= BIG_BASE;
	}
}

static void big_mul_small(bigint *b, uint32_t k) {
	uint64_t carry = 0;
	for (int i = 0; i < b->n; i++) {
		uint64_t cur = (uint64_t)b->limb[i] * k + carry;
		b->limb[i] = (uint32_t)(cur % BIG_BASE);
		carry = cur / BIG_BASE;
	}
	while (carry != 0 && b->n < BIG_LIMBS) {
		b->limb[b->n++] = (uint32_t)(carry % BIG_BASE);
		carry /= BIG_BASE;
	}
}

/* 把大整数写成不含前导零的十进制字符；返回长度。 */
static int big_to_digits(const bigint *b, char *out, int cap) {
	if (b->n == 0) {
		if (cap < 1)
			return 0;
		out[0] = '0';
		return 1;
	}
	int pos = 0;
	for (int i = b->n - 1; i >= 0; i--) {
		uint32_t v = b->limb[i];
		char tmp[9];
		int digits = (i == b->n - 1) ? 0 : 9;
		if (digits == 0) {
			/* 最高 limb 不补零。 */
			char rev[9];
			int len = 0;
			while (v != 0) {
				rev[len++] = (char)('0' + v % 10);
				v /= 10;
			}
			if (len == 0)
				rev[len++] = '0';
			for (int j = len - 1; j >= 0; j--) {
				if (pos < cap)
					out[pos++] = rev[j];
			}
			continue;
		}
		for (int j = 8; j >= 0; j--) {
			tmp[j] = (char)('0' + v % 10);
			v /= 10;
		}
		for (int j = 0; j < 9; j++) {
			if (pos < cap)
				out[pos++] = tmp[j];
		}
	}
	return pos;
}

/* 把 d[0..*np) 舍入到最多 sig 位有效数字（sig >= 1），必要时进位。 */
static void round_sig(char *d, int *np, int *point, int sig) {
	int n = *np;
	int keep = sig < n ? sig : n;
	int round_up = 0;
	if (keep < n) {
		char r = d[keep];
		if (r > '5')
			round_up = 1;
		else if (r == '5') {
			int rest = 0;
			for (int i = keep + 1; i < n; i++) {
				if (d[i] != '0') {
					rest = 1;
					break;
				}
			}
			if (rest)
				round_up = 1;
			else
				round_up = keep > 0 && ((d[keep - 1] - '0') & 1);
		}
	}
	n = keep;
	if (round_up) {
		int i = n - 1;
		while (i >= 0) {
			if (d[i] == '9') {
				d[i] = '0';
				i--;
			} else {
				d[i]++;
				break;
			}
		}
		if (i < 0) {
			memmove(d + 1, d, (size_t)n);
			d[0] = '1';
			n += 1;
			*point += 1;
		}
	}
	*np = n;
}

/* 分解 double：v = m * 2^e。返回 0 正常，1 = inf/nan（mag 里给类型）。 */
static int decompose(double v, uint64_t *m, int *e, int *neg, int *kind) {
	union {
		double d;
		uint64_t u;
	} bits;
	bits.d = v;
	*neg = (int)(bits.u >> 63);
	uint64_t frac = bits.u & ((1ULL << 52) - 1);
	int bexp = (int)((bits.u >> 52) & 0x7ff);
	if (bexp == 0x7ff) {
		*kind = frac != 0 ? 2 : 1; /* 2 = nan, 1 = inf */
		return 1;
	}
	*kind = 0;
	if (bexp == 0) {
		*m = frac;
		*e = -1074;
	} else {
		*m = frac | (1ULL << 52);
		*e = bexp - 1075;
	}
	return 0;
}

/* 生成精确十进制数字：out 为数字串（无小数点），*point = 小数点在
 * out 之前的位数（<= 0 表示 0.00..d0d1..）。返回位数。 */
static int exact_digits(double v, char *out, int cap, int *point) {
	uint64_t m;
	int e, neg, kind;
	if (decompose(v, &m, &e, &neg, &kind))
		return -1;
	if (m == 0) {
		*point = 1;
		if (cap < 1)
			return 0;
		out[0] = '0';
		return 1;
	}
	bigint b;
	big_set_u64(&b, m);
	if (e >= 0) {
		for (int i = 0; i < e; i++)
			big_mul_small(&b, 2);
	} else {
		int k = -e;
		for (int i = 0; i < k; i++)
			big_mul_small(&b, 5);
	}
	int len = big_to_digits(&b, out, cap);
	*point = e >= 0 ? len : len + e;
	return len;
}

/* ---- long double（x86 80 位：64 位尾数含显式整数位 + 15 位指数） ---- */

static int decompose_ld(long double v, uint64_t *m, int *e, int *neg,
    int *kind) {
	struct {
		uint64_t man;
		uint16_t exp_sign;
	} u;
	memset(&u, 0, sizeof(u));
	memcpy(&u, &v, 10);
	uint64_t man = u.man;
	int bexp = (int)(u.exp_sign & 0x7fff);
	*neg = (int)(u.exp_sign >> 15);
	if (bexp == 0x7fff) {
		*kind = man == 0x8000000000000000ULL ? 1 : 2;
		return 1;
	}
	*kind = 0;
	*m = man;
	*e = (bexp == 0 ? 1 : bexp) - 16383 - 63;
	return 0;
}

static int exact_digits_ld(long double v, char *out, int cap, int *point) {
	uint64_t m;
	int e, neg, kind;
	if (decompose_ld(v, &m, &e, &neg, &kind))
		return -1;
	if (m == 0) {
		*point = 1;
		if (cap < 1)
			return 0;
		out[0] = '0';
		return 1;
	}
	bigint b;
	big_set_u64(&b, m);
	if (e >= 0) {
		for (int i = 0; i < e; i++)
			big_mul_small(&b, 2);
	} else {
		int k = -e;
		for (int i = 0; i < k; i++)
			big_mul_small(&b, 5);
	}
	int len = big_to_digits(&b, out, cap);
	*point = e >= 0 ? len : len + e;
	return len;
}

/* 追加若干字符。 */
static int push(char *dst, int cap, int pos, const char *s, int n) {
	for (int i = 0; i < n; i++) {
		if (pos < cap)
			dst[pos] = s[i];
		pos++;
	}
	return pos;
}

/* 把 "d0..dn-1 与 point" 按定点格式写出（不含符号）。 */
static int emit_fixed(char *dst, int cap, const char *digits, int n, int point,
    int prec, int alt) {
	int pos = 0;
	if (point <= 0) {
		pos = push(dst, cap, pos, "0", 1);
	} else {
		for (int i = 0; i < point; i++)
			pos = push(dst, cap, pos, i < n ? &digits[i] : "0", 1);
	}
	if (prec > 0 || alt)
		pos = push(dst, cap, pos, ".", 1);
	for (int k = 0; k < prec; k++) {
		int idx = point + k;
		pos = push(dst, cap, pos, (idx >= 0 && idx < n) ? &digits[idx] : "0", 1);
	}
	return pos;
}

/* %e：d0.d1..d(prec) e±XX */
static int emit_exp(char *dst, int cap, const char *digits, int n, int point,
    int prec, int upper, int alt) {
	int pos = 0;
	pos = push(dst, cap, pos, n > 0 ? digits : "0", 1);
	if (prec > 0 || alt)
		pos = push(dst, cap, pos, ".", 1);
	for (int i = 0; i < prec; i++)
		pos = push(dst, cap, pos, (1 + i) < n ? &digits[1 + i] : "0", 1);
	int exp = (n > 0 ? point : 1) - 1;
	pos = push(dst, cap, pos, upper ? "E" : "e", 1);
	pos = push(dst, cap, pos, exp < 0 ? "-" : "+", 1);
	if (exp < 0)
		exp = -exp;
	char tmp[8];
	int len = 0;
	do {
		tmp[len++] = (char)('0' + exp % 10);
		exp /= 10;
	} while (exp != 0 && len < 8);
	while (len < 2)
		tmp[len++] = '0';
	while (len > 0)
		pos = push(dst, cap, pos, &tmp[--len], 1);
	return pos;
}

/* 去掉小数部分末尾的 0（以及可能留下的小数点）。 */
static void strip_zeros(char *s, int *len) {
	int dot = -1;
	for (int i = 0; i < *len; i++) {
		if (s[i] == '.') {
			dot = i;
			break;
		}
		if (s[i] == 'e' || s[i] == 'E')
			return;
	}
	if (dot < 0)
		return;
	int end = dot;
	for (int i = dot + 1; i < *len; i++) {
		if (s[i] == 'e' || s[i] == 'E') {
			/* 指数形式：先裁剪尾数部分的 0，再接指数。 */
			int tail = i;
			int j = tail - 1;
			while (j > dot && s[j] == '0')
				j--;
			if (j == dot)
				j = dot - 1;
			int explen = *len - tail;
			memmove(s + j + 1, s + tail, (size_t)explen);
			*len = j + 1 + explen;
			return;
		}
		if (s[i] != '0')
			end = i;
	}
	if (end == dot)
		end = dot - 1;
	*len = end + 1;
}

/*
 * 对外入口：把 v 按 conv（'f','F','e','E','g','G'）格式化到 dst。
 * prec < 0 表示未指定（按 6）。alt = '#' 标志。
 * 返回写入长度（含符号），*sign_len 为符号长度（0 或 1）。
 * 返回 -1 表示 inf/nan 已单独处理（见 *kind）。
 */
/* 把“精确数字 + 小数点位置”按 conv 格式化成 %f/%e/%g（不含符号）。
 * digits 会被舍入改写；返回长度。 */
static int format_digits(char *dst, int cap, char *digits, int n, int point,
    int conv, int prec, int alt) {
	int upper = conv == 'F' || conv == 'E' || conv == 'G';
	if (conv == 'f' || conv == 'F') {
		int keep = point + prec;
		if (keep < 0) {
			n = 0;
		} else if (keep == 0) {
			int up = digits[0] > '5';
			if (digits[0] == '5') {
				for (int i = 1; i < n; i++) {
					if (digits[i] != '0') {
						up = 1;
						break;
					}
				}
			}
			if (up) {
				digits[0] = '1';
				n = 1;
				point = 1 - prec;
			} else {
				n = 0;
			}
		} else {
			round_sig(digits, &n, &point, keep);
		}
		return emit_fixed(dst, cap, digits, n, point, prec, alt);
	}

	if (conv == 'e' || conv == 'E') {
		round_sig(digits, &n, &point, prec + 1);
		return emit_exp(dst, cap, digits, n, point, prec, upper, alt);
	}

	/* g/G：先按 P 位有效数字舍入，再决定定点还是指数。 */
	int P = prec == 0 ? 1 : prec;
	round_sig(digits, &n, &point, P);
	int exp10 = (n > 0 ? point : 1) - 1;
	int use_exp = exp10 < -4 || exp10 >= P;
	int len;
	if (use_exp) {
		len = emit_exp(dst, cap, digits, n, point, P - 1, upper, alt);
	} else {
		int frac = P - 1 - exp10;
		if (frac < 0)
			frac = 0;
		len = emit_fixed(dst, cap, digits, n, point, frac, alt);
	}
	if (!alt)
		strip_zeros(dst, &len);
	return len;
}

int __forma_dtoa(char *dst, int cap, double v, int conv, int prec, int alt,
    int *sign_len, int *kind_out) {
	uint64_t m;
	int e, neg, kind;
	int special = decompose(v, &m, &e, &neg, &kind);
	*sign_len = 0;
	if (special) {
		*kind_out = kind; /* 1 = inf, 2 = nan */
		return 0;
	}
	*kind_out = 0;
	if (prec < 0)
		prec = 6;
	if (prec > MAX_PREC)
		prec = MAX_PREC;

	int pos = 0;
	if (neg)
		pos = push(dst, cap, pos, "-", 1);
	*sign_len = pos;

	/* 精确数字（额外留 3 位给舍入判断）。 */
	static char digits[4096];
	int point = 1;
	int n = exact_digits(v, digits, (int)sizeof(digits), &point);
	if (n < 0)
		return -1;
	if (m == 0) {
		n = 1;
	}
	return pos + format_digits(dst + pos, cap - pos, digits, n, point, conv,
	           prec, alt);
}

/* long double 版本的 %f/%e/%g：80 位尾数精确展开（最多 ~5000 位）。 */
int __forma_ldtoa(char *dst, int cap, long double v, int conv, int prec, int alt,
    int *sign_len, int *kind_out) {
	uint64_t m;
	int e, neg, kind;
	int special = decompose_ld(v, &m, &e, &neg, &kind);
	*sign_len = 0;
	if (special) {
		*kind_out = kind;
		return 0;
	}
	*kind_out = 0;
	if (prec < 0)
		prec = 6;
	if (prec > MAX_PREC)
		prec = MAX_PREC;

	int pos = 0;
	if (neg)
		pos = push(dst, cap, pos, "-", 1);
	*sign_len = pos;

	static char digits[13000];
	int point = 1;
	int n = exact_digits_ld(v, digits, (int)sizeof(digits), &point);
	if (n < 0)
		return -1;
	if (m == 0)
		n = 1;
	return pos + format_digits(dst + pos, cap - pos, digits, n, point, conv,
	           prec, alt);
}

/* %La/%LA：80 位 long double 的十六进制形式（mantissa 16 个 nibble，
 * 指数按 0xH.fffp±e 归一；1.0L -> 0x8p-3，与 glibc 一致）。 */
int __forma_lhtoa(char *dst, int cap, long double v, int conv, int prec,
    int alt, int *sign_len, int *kind_out) {
	uint64_t man;
	int e, neg, kind;
	int special = decompose_ld(v, &man, &e, &neg, &kind);
	(void)e;
	*sign_len = 0;
	int pos = 0;
	if (neg)
		pos = push(dst, cap, pos, "-", 1);
	*sign_len = pos;
	if (special) {
		*kind_out = kind;
		return 0;
	}
	*kind_out = 0;
	if (prec > 512)
		prec = 512;

	struct {
		uint64_t man;
		uint16_t exp_sign;
	} u;
	memset(&u, 0, sizeof(u));
	memcpy(&u, &v, 10);
	int bexp = (int)(u.exp_sign & 0x7fff);
	int e2 = (bexp == 0 ? 1 : bexp) - 16383 - 3;

	int upper = conv == 'A';
	const char *hexd = upper ? "0123456789ABCDEF" : "0123456789abcdef";
	pos = push(dst, cap, pos, "0", 1);
	pos = push(dst, cap, pos, upper ? "X" : "x", 1);
	pos = push(dst, cap, pos, &hexd[(man >> 60) & 0xf], 1);

	char nib[15];
	for (int i = 0; i < 15; i++)
		nib[i] = hexd[(man >> (56 - 4 * i)) & 0xf];
	int nd;
	if (prec < 0) {
		nd = 15;
		while (nd > 0 && nib[nd - 1] == '0')
			nd--;
	} else {
		nd = prec > 15 ? 15 : prec;
	}
	if (nd > 0 || alt) {
		pos = push(dst, cap, pos, ".", 1);
		pos = push(dst, cap, pos, nib, nd);
		for (int i = nd; i < prec; i++)
			pos = push(dst, cap, pos, "0", 1);
	}
	pos = push(dst, cap, pos, upper ? "P" : "p", 1);
	pos = push(dst, cap, pos, e2 < 0 ? "-" : "+", 1);
	int ae = e2 < 0 ? -e2 : e2;
	char eb[8];
	int en = 0;
	do {
		eb[en++] = (char)('0' + ae % 10);
		ae /= 10;
	} while (ae != 0);
	while (en > 0)
		pos = push(dst, cap, pos, &eb[--en], 1);
	return pos;
}

/* %a/%A：十六进制浮点。语义与 glibc 一致：
 *   1.0  -> 0x1p+0；0.5 -> 0x1p-1；次正规 -> 0x0.<...>p-1022；
 *   prec 为十六进制小数位数（默认取能精确表示该值的最短形式，去掉尾随 0）。
 *   返回不包含符号的总长度，符号长度由 sign_len 给出；inf/nan 通过 kind_out
 *   返回 1/2（与 __forma_dtoa 一致）。
 */
int __forma_htoa(char *dst, int cap, double v, int conv, int prec, int alt,
    int *sign_len, int *kind_out) {
	uint64_t bits;
	memcpy(&bits, &v, sizeof(bits));
	int neg = (int)(bits >> 63);
	int exp = (int)((bits >> 52) & 0x7ff);
	uint64_t man = bits & ((1ULL << 52) - 1);
	int upper = conv == 'A';
	const char *hexd = upper ? "0123456789ABCDEF" : "0123456789abcdef";

	int pos = 0;
	*sign_len = 0;
	if (neg)
		pos = push(dst, cap, pos, "-", 1);
	*sign_len = pos;

	if (exp == 0x7ff) {
		*kind_out = man != 0 ? 2 : 1;
		return 0;
	}
	*kind_out = 0;

	if (prec > 512)
		prec = 512;

	int lead, e2;
	if (exp == 0 && man == 0) {
		lead = 0;
		e2 = 0;
	} else if (exp == 0) {
		lead = 0;
		e2 = -1022;
	} else {
		lead = 1;
		e2 = exp - 1023;
	}

	pos = push(dst, cap, pos, "0", 1);
	pos = push(dst, cap, pos, upper ? "X" : "x", 1);
	pos = push(dst, cap, pos, &hexd[lead], 1);

	char nib[13];
	for (int i = 0; i < 13; i++)
		nib[i] = hexd[(man >> (48 - 4 * i)) & 0xf];

	int nd;
	if (prec < 0) {
		nd = 13;
		while (nd > 0 && nib[nd - 1] == '0')
			nd--;
	} else {
		nd = prec > 13 ? 13 : prec;
	}

	if (nd > 0 || alt) {
		pos = push(dst, cap, pos, ".", 1);
		pos = push(dst, cap, pos, nib, nd);
		for (int i = nd; i < prec; i++)
			pos = push(dst, cap, pos, "0", 1);
	}

	pos = push(dst, cap, pos, upper ? "P" : "p", 1);
	pos = push(dst, cap, pos, e2 < 0 ? "-" : "+", 1);

	int ae = e2 < 0 ? -e2 : e2;
	char eb[8];
	int en = 0;
	do {
		eb[en++] = (char)('0' + ae % 10);
		ae /= 10;
	} while (ae != 0);
	while (en > 0)
		pos = push(dst, cap, pos, &eb[--en], 1);
	return pos;
}
