/* FormaOS C 运行时：printf 家族（P1）。
 *
 * 语义目标：C11 + POSIX 的 printf，行为由 userspace/tests/cstdiotest 的
 * 期望表锁定（返回值 = 不受缓冲影响的实际写入长度；snprintf 截断仍返回
 * 理论长度；%n 写入目前计数）。
 *
 * 支持：flags `- + space # 0 '`（' 忽略）、width/precision（含 `*`）、
 * 长度 `hh h l ll j z t L`、转换 `d i u o x X c s p n % f F e E g G`
 * 以及位置参数 `%N$d`（位置参数与 `*` 混用属于未定义行为，这里按
 * "不支持"处理：把 spec 原样输出）。
 *
 * 不支持（显式说明，不静默出错）：`%a/%A`、`%m`、宽字符（`%ls/%lc`）。
 */
#include <errno.h>
#include <langinfo.h>
#include <limits.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wchar.h>

#define MAX_POS_ARGS 32

/* forma_float.c：double → 十进制（%f/%e/%g 后端）。 */
int __forma_dtoa(char *dst, int cap, double v, int conv, int prec, int alt,
    int *sign_len, int *kind_out);
/* forma_float.c：double → 十六进制浮点（%a/%A）。 */
int __forma_htoa(char *dst, int cap, double v, int conv, int prec, int alt,
    int *sign_len, int *kind_out);
/* forma_float.c：long double（80 位）版本。 */
int __forma_ldtoa(char *dst, int cap, long double v, int conv, int prec, int alt,
    int *sign_len, int *kind_out);
int __forma_lhtoa(char *dst, int cap, long double v, int conv, int prec,
    int alt, int *sign_len, int *kind_out);

union argval {
	long long i;
	unsigned long long u;
	void *p;
	double d;
};

struct posinfo {
	char type; /* 'i' signed, 'u' unsigned, 'p' pointer, 'd' double */
	unsigned char len;
};

enum lenmod { LEN_NONE, LEN_HH, LEN_H, LEN_L, LEN_LL, LEN_J, LEN_Z, LEN_T, LEN_BIG };

struct spec {
	unsigned left : 1;
	unsigned plus : 1;
	unsigned space : 1;
	unsigned hash : 1;
	unsigned zero : 1;
	int width; /* -1 = none */
	int prec;  /* -1 = none */
	int width_star;
	int prec_star;
	int width_star_index;
	int prec_star_index;
	int value_index;
	enum lenmod len;
	char conv;
};

struct out {
	FILE *fp;
	int fd;   /* >= 0: write(2) sink */
	char *buf;
	size_t cap;
	size_t len;
	int error;
};

static void out_emit(struct out *o, const char *s, size_t n) {
	if (n == 0)
		return;
	if (o->fp != NULL) {
		if (fwrite(s, 1, n, o->fp) != n)
			o->error = 1;
	} else if (o->fd >= 0) {
		size_t done = 0;
		while (done < n) {
			long w = (long)write(o->fd, s + done, n - done);
			if (w <= 0) {
				o->error = 1;
				break;
			}
			done += (size_t)w;
		}
	} else if (o->buf != NULL && o->cap > 0) {
		for (size_t i = 0; i < n; i++) {
			size_t idx = o->len + i;
			if (idx + 1 < o->cap)
				o->buf[idx] = s[i];
		}
	}
	if (o->len + n < o->len)
		o->error = 1;
	else
		o->len += n;
}

static void out_char(struct out *o, char c) {
	out_emit(o, &c, 1);
}

static void out_pad(struct out *o, char c, int n) {
	char pad[64];
	if (n <= 0)
		return;
	memset(pad, c, sizeof(pad));
	while (n > 0) {
		int chunk = n < (int)sizeof(pad) ? n : (int)sizeof(pad);
		out_emit(o, pad, (size_t)chunk);
		n -= chunk;
	}
}

static const char *parse_spec(const char *p, struct spec *sp) {
	memset(sp, 0, sizeof(*sp));
	sp->width = -1;
	sp->prec = -1;
	sp->len = LEN_NONE;

	for (;; p++) {
		switch (*p) {
		case '-':
			sp->left = 1;
			continue;
		case '+':
			sp->plus = 1;
			continue;
		case ' ':
			sp->space = 1;
			continue;
		case '#':
			sp->hash = 1;
			continue;
		case '0':
			sp->zero = 1;
			continue;
		case '\'':
			continue;
		default:
			break;
		}
		break;
	}

	if (*p == '*') {
		p++;
		sp->width_star = 1;
		if (*p >= '1' && *p <= '9') {
			int v = 0;
			while (*p >= '0' && *p <= '9')
				v = v * 10 + (*p++ - '0');
			if (*p == '$') {
				sp->width_star_index = v;
				p++;
			}
		}
	} else if (*p >= '0' && *p <= '9') {
		int v = 0;
		while (*p >= '0' && *p <= '9')
			v = v * 10 + (*p++ - '0');
		/* 位置参数：%N$...（前面允许有 width 数字）。 */
		if (*p == '$') {
			sp->value_index = v;
			p++;
		} else {
			sp->width = v;
		}
	}

	if (*p == '.') {
		p++;
		if (*p == '*') {
			p++;
			sp->prec_star = 1;
			if (*p >= '1' && *p <= '9') {
				int v = 0;
				while (*p >= '0' && *p <= '9')
					v = v * 10 + (*p++ - '0');
				if (*p == '$') {
					sp->prec_star_index = v;
					p++;
				}
			}
		} else {
			int v = 0;
			while (*p >= '0' && *p <= '9')
				v = v * 10 + (*p++ - '0');
			sp->prec = v;
		}
	}

	switch (*p) {
	case 'h':
		p++;
		if (*p == 'h') {
			sp->len = LEN_HH;
			p++;
		} else {
			sp->len = LEN_H;
		}
		break;
	case 'l':
		p++;
		if (*p == 'l') {
			sp->len = LEN_LL;
			p++;
		} else {
			sp->len = LEN_L;
		}
		break;
	case 'j':
		sp->len = LEN_J;
		p++;
		break;
	case 'z':
		sp->len = LEN_Z;
		p++;
		break;
	case 't':
		sp->len = LEN_T;
		p++;
		break;
	case 'L':
		sp->len = LEN_BIG;
		p++;
		break;
	default:
		break;
	}

	if (*p == '\0')
		return NULL;
	sp->conv = *p;
	return p + 1;
}

/* 值的类型分类（位置参数预取用）。 */
static char classify(char conv) {
	switch (conv) {
	case 'd':
	case 'i':
	case 'c':
		return 'i';
	case 'u':
	case 'o':
	case 'x':
	case 'X':
		return 'u';
	case 's':
	case 'p':
	case 'n':
		return 'p';
	case 'f':
	case 'F':
	case 'e':
	case 'E':
	case 'g':
	case 'G':
	case 'a':
	case 'A':
		return 'd';
	default:
		return 0;
	}
}

/*
 * 预扫描：收集位置参数的类型，并按索引顺序预取到 args[]。
 * 返回最大索引；0 表示格式串不含位置参数。
 */
static int prescan_positional(const char *fmt) {
	int max = 0;
	const char *p = fmt;
	while (*p) {
		if (*p++ != '%')
			continue;
		if (*p == '%') {
			p++;
			continue;
		}
		struct spec sp;
		const char *next = parse_spec(p, &sp);
		if (next == NULL)
			break;
		if (sp.value_index > max)
			max = sp.value_index;
		if (sp.width_star_index > max)
			max = sp.width_star_index;
		if (sp.prec_star_index > max)
			max = sp.prec_star_index;
		p = next;
	}
	return max;
}

static void collect_positional(const char *fmt, struct posinfo *info) {
	const char *p = fmt;
	while (*p) {
		if (*p++ != '%')
			continue;
		if (*p == '%') {
			p++;
			continue;
		}
		struct spec sp;
		const char *next = parse_spec(p, &sp);
		if (next == NULL)
			break;
		char type = classify(sp.conv);
		if (sp.value_index > 0 && sp.value_index <= MAX_POS_ARGS && type != 0 &&
		    info[sp.value_index].type == 0) {
			info[sp.value_index].type = type;
			info[sp.value_index].len = (unsigned char)sp.len;
		}
		if (sp.width_star_index > 0 && sp.width_star_index <= MAX_POS_ARGS &&
		    info[sp.width_star_index].type == 0) {
			info[sp.width_star_index].type = 'i';
			info[sp.width_star_index].len = LEN_NONE;
		}
		if (sp.prec_star_index > 0 && sp.prec_star_index <= MAX_POS_ARGS &&
		    info[sp.prec_star_index].type == 0) {
			info[sp.prec_star_index].type = 'i';
			info[sp.prec_star_index].len = LEN_NONE;
		}
		p = next;
	}
}

static void fetch_positional(va_list ap, int max, const struct posinfo *info,
    union argval *args) {
	for (int k = 1; k <= max && k <= MAX_POS_ARGS; k++) {
		switch (info[k].type) {
		case 'i':
			if (info[k].len <= LEN_H)
				args[k].i = (long long)va_arg(ap, int);
			else if (info[k].len == LEN_L)
				args[k].i = (long long)va_arg(ap, long);
			else
				args[k].i = va_arg(ap, long long);
			break;
		case 'u':
			if (info[k].len <= LEN_H)
				args[k].u = (unsigned long long)va_arg(ap, unsigned int);
			else if (info[k].len == LEN_L)
				args[k].u = (unsigned long long)va_arg(ap, unsigned long);
			else
				args[k].u = va_arg(ap, unsigned long long);
			break;
		case 'p':
			args[k].p = va_arg(ap, void *);
			break;
		case 'd':
			args[k].d = va_arg(ap, double);
			break;
		default:
			args[k].u = 0;
			break;
		}
	}
}

struct cursor {
	va_list *ap;
	int positional;
	union argval *args;
};

static long long gate_signed(struct cursor *c, const struct spec *sp) {
	if (c->positional) {
		long long v = c->args[sp->value_index].i;
		switch (sp->len) {
		case LEN_HH:
			return (signed char)v;
		case LEN_H:
			return (short)v;
		case LEN_NONE:
			return (int)v;
		default:
			return v;
		}
	}
	switch (sp->len) {
	case LEN_HH:
		return (signed char)va_arg(*c->ap, int);
	case LEN_H:
		return (short)va_arg(*c->ap, int);
	case LEN_NONE:
		return va_arg(*c->ap, int);
	case LEN_L:
		return va_arg(*c->ap, long);
	case LEN_LL:
	case LEN_J:
		return va_arg(*c->ap, long long);
	case LEN_Z:
		return (long long)va_arg(*c->ap, size_t);
	case LEN_T:
		return (long long)va_arg(*c->ap, ptrdiff_t);
	default:
		return va_arg(*c->ap, long long);
	}
}

static unsigned long long gate_unsigned(struct cursor *c, const struct spec *sp) {
	if (c->positional) {
		unsigned long long v = c->args[sp->value_index].u;
		switch (sp->len) {
		case LEN_HH:
			return (unsigned char)v;
		case LEN_H:
			return (unsigned short)v;
		case LEN_NONE:
			return (unsigned int)v;
		default:
			return v;
		}
	}
	switch (sp->len) {
	case LEN_HH:
		return (unsigned char)va_arg(*c->ap, unsigned int);
	case LEN_H:
		return (unsigned short)va_arg(*c->ap, unsigned int);
	case LEN_NONE:
		return va_arg(*c->ap, unsigned int);
	case LEN_L:
		return va_arg(*c->ap, unsigned long);
	case LEN_LL:
	case LEN_J:
		return va_arg(*c->ap, unsigned long long);
	case LEN_Z:
		return va_arg(*c->ap, size_t);
	case LEN_T:
		return (unsigned long long)va_arg(*c->ap, ptrdiff_t);
	default:
		return va_arg(*c->ap, unsigned long long);
	}
}

static void *gate_pointer(struct cursor *c, const struct spec *sp) {
	if (c->positional)
		return c->args[sp->value_index].p;
	return va_arg(*c->ap, void *);
}

static double gate_double(struct cursor *c, const struct spec *sp) {
	if (c->positional)
		return c->args[sp->value_index].d;
	if (sp->len == LEN_BIG)
		return (double)va_arg(*c->ap, long double);
	return va_arg(*c->ap, double);
}

static int gate_star(struct cursor *c, int index) {
	if (c->positional)
		return (int)c->args[index].i;
	return va_arg(*c->ap, int);
}

/* 输出 "前缀 + 若干位补零 + 数字"，再按 width 补齐。 */
static void emit_number(struct out *o, const struct spec *sp, int width,
    int prec, const char *prefix, int plen, const char *digits, int dlen,
    int allow_zero_pad) {
	int zero_pad = 0;
	if (prec > dlen)
		zero_pad = prec - dlen;
	int total = plen + zero_pad + dlen;
	int pad = width > total ? width - total : 0;
	int zeros_from_flag = 0;
	if (pad > 0 && sp->zero && !sp->left && allow_zero_pad && prec < 0) {
		zeros_from_flag = pad;
		pad = 0;
	}
	if (!sp->left)
		out_pad(o, ' ', pad);
	if (plen > 0)
		out_emit(o, prefix, (size_t)plen);
	out_pad(o, '0', zeros_from_flag + zero_pad);
	out_emit(o, digits, (size_t)dlen);
	if (sp->left)
		out_pad(o, ' ', pad);
}

static void emit_padded_string(struct out *o, const struct spec *sp, int width,
    const char *s, int slen) {
	int pad = width > slen ? width - slen : 0;
	if (!sp->left)
		out_pad(o, ' ', pad);
	if (slen > 0)
		out_emit(o, s, (size_t)slen);
	if (sp->left)
		out_pad(o, ' ', pad);
}

static int vformat(struct out *o, const char *fmt, va_list ap) {
	int maxpos = prescan_positional(fmt);
	int positional = maxpos > 0;
	union argval args[MAX_POS_ARGS + 1];
	struct posinfo info[MAX_POS_ARGS + 1];
	memset(args, 0, sizeof(args));
	memset(info, 0, sizeof(info));
	va_list ap_main;
	va_copy(ap_main, ap);
	if (positional) {
		if (maxpos > MAX_POS_ARGS) {
			va_end(ap_main);
			return -1;
		}
		collect_positional(fmt, info);
		fetch_positional(ap, maxpos, info, args);
	}
	struct cursor c = {
	    .ap = &ap_main,
	    .positional = positional,
	    .args = args,
	};

	const char *p = fmt;
	while (*p != '\0') {
		if (*p != '%') {
			const char *start = p;
			while (*p != '\0' && *p != '%')
				p++;
			out_emit(o, start, (size_t)(p - start));
			continue;
		}
		p++;
		if (*p == '%') {
			out_char(o, '%');
			p++;
			continue;
		}
		struct spec sp;
		const char *next = parse_spec(p, &sp);
		if (next == NULL) {
			out_char(o, '%');
			break;
		}
		int width = sp.width;
		int prec = sp.prec;
		int bad = 0;
		if (sp.width_star) {
			if (positional && sp.width_star_index > 0)
				width = gate_star(&c, sp.width_star_index);
			else if (!positional)
				width = gate_star(&c, 0);
			else
				bad = 1;
			if (width < 0) {
				sp.left = 1;
				width = -width;
			}
		}
		if (sp.prec_star) {
			if (positional && sp.prec_star_index > 0)
				prec = gate_star(&c, sp.prec_star_index);
			else if (!positional)
				prec = gate_star(&c, 0);
			else
				bad = 1;
			if (prec < 0)
				prec = -1;
		}
		if (positional && sp.value_index == 0)
			bad = 1;
		if (bad) {
			/* 不支持的组合：原样输出 spec（可见、可断言）。 */
			out_char(o, '%');
			out_emit(o, p, (size_t)(next - p));
			p = next;
			continue;
		}

		switch (sp.conv) {
		case 'd':
		case 'i': {
			long long v = gate_signed(&c, &sp);
			unsigned long long mag;
			int neg = v < 0;
			mag = neg ? (unsigned long long)(-(v + 1)) + 1ULL : (unsigned long long)v;
			char digits[24];
			int n = 0;
			do {
				digits[n++] = (char)('0' + (int)(mag % 10));
				mag /= 10;
			} while (mag != 0);
			char rev[24];
			for (int i = 0; i < n; i++)
				rev[i] = digits[n - 1 - i];
			int is_zero = n == 1 && rev[0] == '0';
			if (prec == 0 && is_zero)
				n = 0;
			char prefix[2];
			int plen = 0;
			if (neg)
				prefix[plen++] = '-';
			else if (sp.plus)
				prefix[plen++] = '+';
			else if (sp.space)
				prefix[plen++] = ' ';
			emit_number(o, &sp, width, prec, prefix, plen, rev, n, 1);
			break;
		}
		case 'u':
		case 'o':
		case 'x':
		case 'X': {
			unsigned long long v = gate_unsigned(&c, &sp);
			unsigned base = 10;
			if (sp.conv == 'o')
				base = 8;
			else if (sp.conv == 'x' || sp.conv == 'X')
				base = 16;
			const char *alphabet = sp.conv == 'X' ? "0123456789ABCDEF"
							     : "0123456789abcdef";
			char digits[24];
			int n = 0;
			do {
				digits[n++] = alphabet[v % base];
				v /= base;
			} while (v != 0);
			char rev[24];
			for (int i = 0; i < n; i++)
				rev[i] = digits[n - 1 - i];
			char prefix[3];
			int plen = 0;
			int is_zero = n == 1 && rev[0] == '0';
			if (sp.hash) {
				if (sp.conv == 'o') {
					if (rev[0] != '0') {
						/* 八进制前缀就是前导 0，作为数字位补。 */
						for (int i = n; i > 0; i--)
							rev[i] = rev[i - 1];
						rev[0] = '0';
						n += 1;
					}
				} else if (!is_zero) {
					prefix[plen++] = '0';
					prefix[plen++] = sp.conv;
				}
			}
			if (prec == 0 && is_zero)
				n = 0;
			emit_number(o, &sp, width, prec, prefix, plen, rev, n, 1);
			break;
		}
		case 'c': {
			int ch = (int)gate_signed(&c, &sp);
			if (sp.len == LEN_L) {
				/* %lc：宽字符 → 多字节（C locale 下 <= 0xFF）。 */
				char mb[8];
				mbstate_t st;
				memset(&st, 0, sizeof(st));
				size_t r = wcrtomb(mb, (wchar_t)ch, &st);
				if (r == (size_t)-1) {
					bad = 1;
					break;
				}
				emit_padded_string(o, &sp, width, mb, (int)r);
				break;
			}
			char byte = (char)ch;
			emit_padded_string(o, &sp, width, &byte, 1);
			break;
		}
		case 's': {
			const char *s = gate_pointer(&c, &sp);
			if (s == NULL)
				s = "(null)";
			if (sp.len == LEN_L) {
				/* %ls：宽字符串 → 多字节；precision 按字节截断。 */
				const wchar_t *ws = (const wchar_t *)s;
				static char mb[4096];
				int n = 0;
				mbstate_t st;
				memset(&st, 0, sizeof(st));
				while (ws[n] != L'\0' && n < (int)sizeof(mb) - 1) {
					char tmp[8];
					size_t r = wcrtomb(tmp, ws[n], &st);
					if (r == (size_t)-1)
						break;
					if (prec >= 0 && n + (int)r > prec)
						break;
					for (size_t k = 0; k < r; k++)
						mb[n++] = tmp[k];
				}
				emit_padded_string(o, &sp, width, mb, n);
				break;
			}
			int len = 0;
			if (prec >= 0) {
				while (len < prec && s[len] != '\0')
					len++;
			} else {
				while (s[len] != '\0')
					len++;
			}
			emit_padded_string(o, &sp, width, s, len);
			break;
		}
		case 'm': {
			/* POSIX %m：输出当前 errno 的 strerror 文本，不消耗实参。 */
			const char *msg = strerror(errno);
			int len = 0;
			while (msg[len] != '\0' && (prec < 0 || len < prec))
				len++;
			emit_padded_string(o, &sp, width, msg, len);
			break;
		}
		case 'p': {
			uintptr_t v = (uintptr_t)gate_pointer(&c, &sp);
			char digits[24];
			int n = 0;
			do {
				digits[n++] = "0123456789abcdef"[v % 16];
				v /= 16;
			} while (v != 0);
			char rev[24];
			for (int i = 0; i < n; i++)
				rev[i] = digits[n - 1 - i];
			emit_number(o, &sp, width, prec, "0x", 2, rev, n, 1);
			break;
		}
		case 'n': {
			void *ptr = gate_pointer(&c, &sp);
			if (ptr != NULL) {
				switch (sp.len) {
				case LEN_HH:
					*(signed char *)ptr = (signed char)o->len;
					break;
				case LEN_H:
					*(short *)ptr = (short)o->len;
					break;
				case LEN_NONE:
					*(int *)ptr = (int)o->len;
					break;
				case LEN_L:
					*(long *)ptr = (long)o->len;
					break;
				case LEN_LL:
				case LEN_J:
					*(long long *)ptr = (long long)o->len;
					break;
				case LEN_Z:
					*(size_t *)ptr = o->len;
					break;
				case LEN_T:
					*(ptrdiff_t *)ptr = (ptrdiff_t)o->len;
					break;
				default:
					*(int *)ptr = (int)o->len;
					break;
				}
			}
			break;
		}
		case 'f':
		case 'F':
		case 'e':
		case 'E':
		case 'g':
		case 'G':
		case 'a':
		case 'A': {
			int is_ld = (sp.len == LEN_BIG) && !c.positional;
			long double lv = 0.0L;
			double dv = 0.0;
			if (is_ld)
				lv = va_arg(*c.ap, long double);
			else
				dv = gate_double(&c, &sp);
			int upper = sp.conv == 'F' || sp.conv == 'E' ||
			    sp.conv == 'G' || sp.conv == 'A';
			char body_buf[16200];
			char *body = body_buf;
			int sign_len = 0;
			int kind = 0;
			int len;
			if (sp.conv == 'a' || sp.conv == 'A')
				len = is_ld
				    ? __forma_lhtoa(body, (int)sizeof(body_buf), lv, sp.conv,
				          prec, sp.hash, &sign_len, &kind)
				    : __forma_htoa(body, (int)sizeof(body_buf), dv, sp.conv,
				          prec, sp.hash, &sign_len, &kind);
			else
				len = is_ld
				    ? __forma_ldtoa(body, (int)sizeof(body_buf), lv, sp.conv,
				          prec, sp.hash, &sign_len, &kind)
				    : __forma_dtoa(body, (int)sizeof(body_buf), dv, sp.conv,
				          prec, sp.hash, &sign_len, &kind);
			if (len < 0) {
				bad = 1;
				break;
			}
			if (kind != 0) {
				const char *text = kind == 1 ? (upper ? "INF" : "inf")
							     : (upper ? "NAN" : "nan");
				char combined[8];
				int clen = 0;
				for (int i = 0; i < sign_len; i++)
					combined[clen++] = body[i];
				for (int i = 0; i < 3; i++)
					combined[clen++] = text[i];
				emit_padded_string(o, &sp, width, combined, clen);
				break;
			}
			if (len > (int)sizeof(body_buf))
				len = (int)sizeof(body_buf);
			/* LC_NUMERIC：小数分隔符。当前实现只替换单字节分隔符
			 * （我们提供的 locale 都是 '.' 或 ','）。 */
			if (sp.conv != 'a' && sp.conv != 'A') {
				const char *radix = nl_langinfo(RADIXCHAR);
				if (radix[0] != '\0' && radix[1] == '\0' &&
				    radix[0] != '.') {
					for (int i = sign_len; i < len; i++) {
						if (body[i] == '.') {
							body[i] = radix[0];
							break;
						}
					}
				}
			}
			/* 符号之后按 width 补位；0 填充插在符号后面。 */
			int pad = width > len ? width - len : 0;
			if (pad > 0 && sp.zero && !sp.left) {
				out_emit(o, body, (size_t)sign_len);
				out_pad(o, '0', pad);
				out_emit(o, body + sign_len, (size_t)(len - sign_len));
			} else {
				if (!sp.left)
					out_pad(o, ' ', pad);
				out_emit(o, body, (size_t)len);
				if (sp.left)
					out_pad(o, ' ', pad);
			}
			break;
		}
		default:
			bad = 1;
			break;
		}
		if (bad) {
			out_char(o, '%');
			out_emit(o, p, (size_t)(next - p));
		}
		p = next;
	}
	va_end(ap_main);
	return o->error ? -1 : (int)o->len;
}

int vfprintf(FILE *fp, const char *fmt, va_list ap) {
	if (fp == NULL) {
		errno = EBADF;
		return -1;
	}
	struct out o = {.fp = fp, .fd = -1, .buf = NULL, .cap = 0, .len = 0, .error = 0};
	return vformat(&o, fmt, ap);
}

int vprintf(const char *fmt, va_list ap) {
	return vfprintf(stdout, fmt, ap);
}

int vdprintf(int fd, const char *fmt, va_list ap) {
	struct out o = {.fp = NULL, .fd = fd, .buf = NULL, .cap = 0, .len = 0, .error = 0};
	return vformat(&o, fmt, ap);
}

int vsnprintf(char *buf, size_t cap, const char *fmt, va_list ap) {
	struct out o = {.fp = NULL, .fd = -1, .buf = buf, .cap = cap, .len = 0, .error = 0};
	int result = vformat(&o, fmt, ap);
	if (buf != NULL && cap > 0) {
		size_t used = o.len < cap - 1 ? o.len : cap - 1;
		buf[used] = '\0';
	}
	return result;
}

int vsprintf(char *buf, const char *fmt, va_list ap) {
	struct out o = {
	    .fp = NULL, .fd = -1, .buf = buf, .cap = (size_t)-1, .len = 0, .error = 0};
	int result = vformat(&o, fmt, ap);
	if (buf != NULL)
		buf[o.len] = '\0';
	return result;
}

int fprintf(FILE *fp, const char *fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int result = vfprintf(fp, fmt, ap);
	va_end(ap);
	return result;
}

int printf(const char *fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int result = vfprintf(stdout, fmt, ap);
	va_end(ap);
	return result;
}

int dprintf(int fd, const char *fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int result = vdprintf(fd, fmt, ap);
	va_end(ap);
	return result;
}

int snprintf(char *buf, size_t cap, const char *fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int result = vsnprintf(buf, cap, fmt, ap);
	va_end(ap);
	return result;
}

int sprintf(char *buf, const char *fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int result = vsprintf(buf, fmt, ap);
	va_end(ap);
	return result;
}

int vasprintf(char **strp, const char *fmt, va_list ap) {
	va_list probe;
	va_copy(probe, ap);
	struct out o = {.fp = NULL, .fd = -1, .buf = NULL, .cap = 0, .len = 0, .error = 0};
	int needed = vformat(&o, fmt, probe);
	va_end(probe);
	if (needed < 0) {
		*strp = NULL;
		return -1;
	}
	char *buf = malloc((size_t)needed + 1);
	if (buf == NULL) {
		*strp = NULL;
		errno = ENOMEM;
		return -1;
	}
	int written = vsnprintf(buf, (size_t)needed + 1, fmt, ap);
	if (written < 0) {
		free(buf);
		*strp = NULL;
		return -1;
	}
	*strp = buf;
	return written;
}

int asprintf(char **strp, const char *fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int result = vasprintf(strp, fmt, ap);
	va_end(ap);
	return result;
}
