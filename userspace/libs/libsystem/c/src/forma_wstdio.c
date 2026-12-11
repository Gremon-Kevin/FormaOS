/* FormaOS C 运行时：宽字符 stdio（C locale，一字节 = 一字符）。
 *
 * 宽流架在窄流之上：fgetwc/fputwc 每次转换一个字节，足以支撑
 * std::wcout/std::wcin 在 C locale 下的行为。
 *
 * 宽格式化（wprintf/fwprintf/swprintf）**不再**把格式串整体窄化：
 * 它逐个转换解析，%ls/%lc 会先把宽实参转成多字节串，再复用 vsnprintf
 * 格式化该单个转换。位置参数（%N$）不走这条路径（退回整体窄化，明确
 * 不支持混合宽实参）。
 */
#include <errno.h>
#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

int fwide(FILE *fp, int mode) {
	(void)fp;
	(void)mode;
	return 0;
}

wint_t fgetwc(FILE *fp) {
	int c = fgetc(fp);
	return (c == EOF) ? WEOF : (wint_t)(unsigned char)c;
}

wint_t getwc(FILE *fp) { return fgetwc(fp); }
wint_t getwchar(void) { return fgetwc(stdin); }
wint_t putwchar(wchar_t wc) { return fputwc(wc, stdout); }

wint_t fputwc(wchar_t wc, FILE *fp) {
	char b;
	size_t n = wcrtomb(&b, wc, 0);
	if (n != 1)
		return WEOF;
	return fputc((unsigned char)b, fp) == EOF ? WEOF : (wint_t)wc;
}

wint_t putwc(wchar_t wc, FILE *fp) { return fputwc(wc, fp); }

wint_t ungetwc(wint_t wc, FILE *fp) {
	if (wc > 0xff)
		return WEOF;
	return ungetc((int)(unsigned char)wc, fp) == EOF ? WEOF : wc;
}

wchar_t *fgetws(wchar_t *__restrict dst, int n, FILE *__restrict fp) {
	if (n <= 0)
		return dst;
	int i = 0;
	while (i < n - 1) {
		wint_t wc = fgetwc(fp);
		if (wc == WEOF)
			break;
		dst[i++] = (wchar_t)wc;
		if (wc == L'\n')
			break;
	}
	dst[i] = 0;
	return (i == 0 && n > 0) ? 0 : dst;
}

int fputws(const wchar_t *__restrict src, FILE *__restrict fp) {
	for (; *src; src++)
		if (fputwc(*src, fp) == WEOF)
			return EOF;
	return 0;
}

/* ---------------- 宽格式化核心 ---------------- */

struct wout {
	FILE *fp;
	wchar_t *dst;
	size_t cap;
	size_t len;
	int overflow;
};

static void wout_bytes(struct wout *o, const char *s, size_t n) {
	for (size_t i = 0; i < n; i++) {
		if (o->dst != 0) {
			if (o->len + 1 < o->cap)
				o->dst[o->len] = (wchar_t)(unsigned char)s[i];
			else
				o->overflow = 1;
			o->len++;
		} else {
			if (fputc((unsigned char)s[i], o->fp) == EOF)
				o->overflow = 1;
			o->len++;
		}
	}
}

static void wout_puts(struct wout *o, const char *s) {
	wout_bytes(o, s, strlen(s));
}

static void wout_wchar(struct wout *o, wchar_t wc) {
	if (o->dst != 0) {
		if (o->len + 1 < o->cap)
			o->dst[o->len] = wc;
		else
			o->overflow = 1;
		o->len++;
		return;
	}
	char mb[8];
	size_t n = wcrtomb(mb, wc, 0);
	if (n == (size_t)-1) {
		o->overflow = 1;
		return;
	}
	for (size_t i = 0; i < n; i++)
		if (fputc((unsigned char)mb[i], o->fp) == EOF)
			o->overflow = 1;
	o->len++;
}

/* 把宽字符串转成多字节（最多 prec 个宽字符；prec<0 表示全部）。
 * 返回 malloc 的缓冲（调用方 free），长度写入 *out_len。 */
static char *wide_to_mb(const wchar_t *ws, int prec, int *out_len) {
	size_t wlen = 0;
	while (ws[wlen] && (prec < 0 || (int)wlen < prec))
		wlen++;
	char *buf = malloc(wlen * 4 + 1);
	if (buf == 0) {
		*out_len = 0;
		return 0;
	}
	size_t n = 0;
	mbstate_t st;
	memset(&st, 0, sizeof(st));
	for (size_t i = 0; i < wlen; i++) {
		char tmp[8];
		size_t r = wcrtomb(tmp, ws[i], &st);
		if (r == (size_t)-1)
			break;
		memcpy(buf + n, tmp, r);
		n += r;
	}
	buf[n] = 0;
	*out_len = (int)n;
	return buf;
}

/* 解析一个格式说明；返回指向 conv 之后的指针，失败返回 NULL。
 * nf 输出等价的窄格式（长度修饰统一提升为 ll/L，数值实参由调用方转换）。 */
struct wspec {
	int left, plus, space, hash, zero;
	int width;   /* 0 = 未指定 */
	int prec;    /* -1 = 未指定 */
	int length;  /* 0 无, 1 l, 2 ll, 3 h, 4 hh, 5 L, 6 j/z/t */
	wchar_t conv;
	int positional;
};

/* 宽字符串按宽字符数补位输出（%ls / %s 的宽语义）。 */
static void emit_wchars(struct wout *o, const struct wspec *sp, int width,
    const wchar_t *ws, int len) {
	int pad = width > len ? width - len : 0;
	if (!sp->left)
		for (int i = 0; i < pad; i++)
			wout_wchar(o, L' ');
	for (int i = 0; i < len; i++)
		wout_wchar(o, ws[i]);
	if (sp->left)
		for (int i = 0; i < pad; i++)
			wout_wchar(o, L' ');
}

static const wchar_t *parse_wspec(const wchar_t *p, struct wspec *sp,
    struct wout *o) {
	(void)o;
	memset(sp, 0, sizeof(*sp));
	sp->prec = -1;
	while (*p == L'-' || *p == L'+' || *p == L' ' || *p == L'#' || *p == L'0' ||
	    *p == L'\'') {
		switch (*p) {
		case L'-': sp->left = 1; break;
		case L'+': sp->plus = 1; break;
		case L' ': sp->space = 1; break;
		case L'#': sp->hash = 1; break;
		case L'0': sp->zero = 1; break;
		default: break;
		}
		p++;
	}
	if (*p == L'*') {
		sp->width = -2; /* 星号：由调用方补 */
		p++;
	} else {
		while (*p >= L'0' && *p <= L'9')
			sp->width = sp->width * 10 + (int)(*p++ - L'0');
	}
	if (*p == L'.') {
		p++;
		if (*p == L'*') {
			sp->prec = -2;
			p++;
		} else {
			sp->prec = 0;
			while (*p >= L'0' && *p <= L'9')
				sp->prec = sp->prec * 10 + (int)(*p++ - L'0');
		}
	}
	if (*p == L'h') {
		sp->length = 3;
		p++;
		if (*p == L'h') {
			sp->length = 4;
			p++;
		}
	} else if (*p == L'l') {
		sp->length = 1;
		p++;
		if (*p == L'l') {
			sp->length = 2;
			p++;
		}
	} else if (*p == L'L') {
		sp->length = 5;
		p++;
	} else if (*p == L'j' || *p == L'z' || *p == L't') {
		sp->length = 6;
		p++;
	}
	sp->conv = *p;
	if (sp->conv != 0)
		p++;
	return p;
}

/* 组装窄格式：%flags width .prec length conv（length 已归一）。 */
static void build_nf(char *nf, size_t n, const struct wspec *sp,
    const char *length, char conv) {
	size_t i = 0;
	nf[i++] = '%';
	if (sp->left) nf[i++] = '-';
	if (sp->plus) nf[i++] = '+';
	if (sp->space) nf[i++] = ' ';
	if (sp->hash) nf[i++] = '#';
	if (sp->zero) nf[i++] = '0';
	if (sp->width > 0) {
		char wb[16];
		int m = snprintf(wb, sizeof(wb), "%d", sp->width);
		for (int k = 0; k < m && i + 1 < n; k++)
			nf[i++] = wb[k];
	}
	if (sp->prec >= 0) {
		nf[i++] = '.';
		char pb[16];
		int m = snprintf(pb, sizeof(pb), "%d", sp->prec);
		for (int k = 0; k < m && i + 1 < n; k++)
			nf[i++] = pb[k];
	}
	for (const char *q = length; *q && i + 1 < n; q++)
		nf[i++] = *q;
	nf[i++] = conv;
	nf[i] = 0;
}

static int wide_printf_core(struct wout *o, const wchar_t *fmt, va_list ap) {
	const wchar_t *p = fmt;
	while (*p) {
		if (*p != L'%') {
			wout_wchar(o, *p++);
			continue;
		}
		const wchar_t *start = p;
		p++;
		if (*p == L'%') {
			wout_bytes(o, "%", 1);
			p++;
			continue;
		}
		/* 位置参数：退回整体窄化（不支持宽实参混合）。 */
		{
			const wchar_t *q = p;
			int pos = 0;
			while (*q >= L'0' && *q <= L'9') {
				pos = pos * 10 + (int)(*q - L'0');
				q++;
			}
			if (*q == L'$') {
				/* 把整段（含 %）按字节输出，避免静默改语义。 */
				wout_wchar(o, L'%');
				while (p < q + 1)
					wout_wchar(o, *p++);
				continue;
			}
		}

		struct wspec sp;
		p = parse_wspec(p, &sp, o);
		if (sp.conv == 0)
			break;
		if (sp.width == -2) {
			int w = va_arg(ap, int);
			if (w < 0) {
				sp.left = 1;
				sp.width = -w;
			} else {
				sp.width = w;
			}
		}
		if (sp.prec == -2) {
			int pr = va_arg(ap, int);
			sp.prec = pr < 0 ? -1 : pr;
		}

		char tmp[4096];
		int n = 0;
		switch (sp.conv) {
		case 'd':
		case 'i': {
			long long v;
			if (sp.length == 1 || sp.length == 6)
				v = va_arg(ap, long);
			else if (sp.length == 2)
				v = va_arg(ap, long long);
			else
				v = va_arg(ap, int);
			if (sp.length == 3)
				v = (short)v;
			else if (sp.length == 4)
				v = (signed char)v;
			char nf[32];
			build_nf(nf, sizeof(nf), &sp, "ll", 'd');
			n = snprintf(tmp, sizeof(tmp), nf, v);
			break;
		}
		case 'u':
		case 'o':
		case 'x':
		case 'X': {
			unsigned long long v;
			if (sp.length == 1 || sp.length == 6)
				v = va_arg(ap, unsigned long);
			else if (sp.length == 2)
				v = va_arg(ap, unsigned long long);
			else
				v = va_arg(ap, unsigned int);
			if (sp.length == 3)
				v = (unsigned short)v;
			else if (sp.length == 4)
				v = (unsigned char)v;
			char nf[32];
			build_nf(nf, sizeof(nf), &sp, "ll", (char)sp.conv);
			n = snprintf(tmp, sizeof(tmp), nf, v);
			break;
		}
		case 'c': {
			wchar_t wc;
			if (sp.length == 1) {
				wc = (wchar_t)va_arg(ap, wint_t);
			} else {
				int ch = va_arg(ap, int);
				char cb = (char)ch;
				mbstate_t st;
				wchar_t tmpwc = 0;
				memset(&st, 0, sizeof(st));
				size_t r = mbrtowc(&tmpwc, &cb, 1, &st);
				wc = (r == (size_t)-1 || r == (size_t)-2)
				         ? (wchar_t)(unsigned char)ch
				         : tmpwc;
			}
			wchar_t one[2] = {wc, 0};
			emit_wchars(o, &sp, sp.width, one, 1);
			continue;
		}
		case 's': {
			if (sp.length == 1) {
				const wchar_t *ws = va_arg(ap, const wchar_t *);
				if (ws == 0)
					ws = L"(null)";
				int len = 0;
				while (ws[len] && (sp.prec < 0 || len < sp.prec))
					len++;
				emit_wchars(o, &sp, sp.width, ws, len);
			} else {
				const char *s = va_arg(ap, const char *);
				if (s == 0)
					s = "(null)";
				size_t n = strlen(s) + 1;
				wchar_t *ws = malloc(n * sizeof(wchar_t));
				if (ws == 0) {
					o->overflow = 1;
					continue;
				}
				int used = 0, out = 0;
				mbstate_t st;
				memset(&st, 0, sizeof(st));
				while (s[used] && (sp.prec < 0 || used < sp.prec) &&
				    out < (int)n - 1) {
					wchar_t wc;
					size_t avail = n - (size_t)used;
					if (avail > 4)
						avail = 4;
					size_t r = mbrtowc(&wc, s + used, avail, &st);
					if (r == (size_t)-1 || r == (size_t)-2) {
						ws[out++] = (wchar_t)(unsigned char)s[used++];
						continue;
					}
					if (r == 0)
						break;
					ws[out++] = wc;
					used += (int)r;
				}
				emit_wchars(o, &sp, sp.width, ws, out);
				free(ws);
			}
			continue;
		}
		case 'p': {
			char nf[32];
			build_nf(nf, sizeof(nf), &sp, "", 'p');
			n = snprintf(tmp, sizeof(tmp), nf, va_arg(ap, void *));
			break;
		}
		case 'n': {
			void *ptr = va_arg(ap, void *);
			if (ptr != 0) {
				switch (sp.length) {
				case 4: *(signed char *)ptr = (signed char)o->len; break;
				case 3: *(short *)ptr = (short)o->len; break;
				case 1: *(long *)ptr = (long)o->len; break;
				case 2:
				case 6: *(long long *)ptr = (long long)o->len; break;
				default: *(int *)ptr = (int)o->len; break;
				}
			}
			continue;
		}
		case 'm': {
			char nf[32];
			build_nf(nf, sizeof(nf), &sp, "", 's');
			n = snprintf(tmp, sizeof(tmp), nf, strerror(errno));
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
			char nf[32];
			if (sp.length == 5) {
				build_nf(nf, sizeof(nf), &sp, "L", (char)sp.conv);
				n = snprintf(tmp, sizeof(tmp), nf, va_arg(ap, long double));
			} else {
				build_nf(nf, sizeof(nf), &sp, "", (char)sp.conv);
				n = snprintf(tmp, sizeof(tmp), nf, va_arg(ap, double));
			}
			break;
		}
		default:
			/* 未知转换：原样输出。 */
			for (const wchar_t *q = start; q < p; q++)
				wout_wchar(o, *q);
			continue;
		}
		if (n < 0) {
			o->overflow = 1;
			continue;
		}
		wout_bytes(o, tmp, (size_t)(n < (int)sizeof(tmp) ? n : (int)sizeof(tmp) - 1));
	}
	return o->overflow ? -1 : (int)o->len;
}

/* 旧的整体窄化路径：位置参数等退化场景用。 */
static char *narrow_format(const wchar_t *fmt) {
	size_t n = wcslen(fmt);
	char *p = malloc(n + 1);
	if (p == 0)
		return 0;
	for (size_t i = 0; i < n; i++)
		p[i] = (fmt[i] >= 0x20 && fmt[i] < 0x7f) ? (char)fmt[i] : '?';
	p[n] = 0;
	return p;
}

int vfwprintf(FILE *fp, const wchar_t *fmt, va_list ap) {
	struct wout o = {.fp = fp};
	return wide_printf_core(&o, fmt, ap);
}

int fwprintf(FILE *__restrict fp, const wchar_t *__restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vfwprintf(fp, fmt, ap);
	va_end(ap);
	return n;
}

int wprintf(const wchar_t *__restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vfwprintf(stdout, fmt, ap);
	va_end(ap);
	return n;
}

int vswprintf(wchar_t *__restrict dst, size_t cap,
    const wchar_t *__restrict fmt, va_list ap) {
	struct wout o = {.dst = dst, .cap = cap};
	int n = wide_printf_core(&o, fmt, ap);
	if (o.overflow)
		return -1;
	if (cap != 0)
		dst[o.len < cap ? o.len : cap - 1] = 0;
	return n;
}

int swprintf(wchar_t *__restrict dst, size_t cap, const wchar_t *__restrict fmt,
    ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vswprintf(dst, cap, fmt, ap);
	va_end(ap);
	return n;
}

/* 保留：位置参数退化路径（未在核心中使用，供后续扩展）。 */
__attribute__((unused)) static int wide_printf_narrowed(FILE *fp,
    const wchar_t *fmt, va_list ap) {
	char *nfmt = narrow_format(fmt);
	if (nfmt == 0)
		return -1;
	int n = vfprintf(fp, nfmt, ap);
	free(nfmt);
	return n;
}
