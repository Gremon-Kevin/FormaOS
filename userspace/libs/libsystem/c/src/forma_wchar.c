/* FormaOS C 运行时：<wchar.h> 实现（C locale，一字节 = 一字符）。
 *
 * 设计：
 *   - 宽字符串/内存函数是简单的码位循环（上游 FreeBSD 的版本依赖 rune 表，
 *     C locale 下没有额外语义）；
 *   - 多字节转换把每个字节映射为同值 wchar_t（与 glibc/FreeBSD 的 C locale
 *     一致），因此 mbsrtowcs/wcsrtombs 只是逐字节复制；
 *   - wcscoll/wcsxfrm 在 C locale 下按码位比较/复制；
 *   - wcstol 家族按 POSIX 语义（base 2..36、0 前缀、ERANGE 饱和）；
 *   - wcstod 家族复用 strtod（转成窄字符串后解析）。
 */
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#include "collate.h"

size_t wcslen(const wchar_t *s) {
	const wchar_t *p = s;
	while (*p)
		p++;
	return (size_t)(p - s);
}

size_t wcsnlen(const wchar_t *s, size_t maxlen) {
	size_t n = 0;
	while (n < maxlen && s[n])
		n++;
	return n;
}

wchar_t *wcscpy(wchar_t *__restrict d, const wchar_t *__restrict s) {
	wchar_t *r = d;
	while ((*d++ = *s++) != 0)
		;
	return r;
}

wchar_t *wcsncpy(wchar_t *__restrict d, const wchar_t *__restrict s, size_t n) {
	wchar_t *r = d;
	while (n > 0 && *s) {
		*d++ = *s++;
		n--;
	}
	while (n-- > 0)
		*d++ = 0;
	return r;
}

wchar_t *wcscat(wchar_t *__restrict d, const wchar_t *__restrict s) {
	wcscpy(d + wcslen(d), s);
	return d;
}

wchar_t *wcsncat(wchar_t *__restrict d, const wchar_t *__restrict s, size_t n) {
	wchar_t *p = d + wcslen(d);
	while (n-- > 0 && *s)
		*p++ = *s++;
	*p = 0;
	return d;
}

int wcscmp(const wchar_t *a, const wchar_t *b) {
	while (*a && *a == *b) {
		a++;
		b++;
	}
	return (*a > *b) - (*a < *b);
}

int wcsncmp(const wchar_t *a, const wchar_t *b, size_t n) {
	while (n > 0 && *a && *a == *b) {
		a++;
		b++;
		n--;
	}
	if (n == 0)
		return 0;
	return (*a > *b) - (*a < *b);
}

static wchar_t fold(wchar_t c) {
	return (c >= L'A' && c <= L'Z') ? (wchar_t)(c - L'A' + L'a') : c;
}

int wcscasecmp(const wchar_t *a, const wchar_t *b) {
	while (*a && fold(*a) == fold(*b)) {
		a++;
		b++;
	}
	return (int)fold(*a) - (int)fold(*b);
}

int wcsncasecmp(const wchar_t *a, const wchar_t *b, size_t n) {
	while (n > 0 && *a && fold(*a) == fold(*b)) {
		a++;
		b++;
		n--;
	}
	if (n == 0)
		return 0;
	return (int)fold(*a) - (int)fold(*b);
}

wchar_t *wcschr(const wchar_t *s, wchar_t c) {
	for (;; s++) {
		if (*s == c)
			return (wchar_t *)s;
		if (*s == 0)
			return 0;
	}
}

wchar_t *wcsrchr(const wchar_t *s, wchar_t c) {
	const wchar_t *last = 0;
	for (;; s++) {
		if (*s == c)
			last = s;
		if (*s == 0)
			return (wchar_t *)last;
	}
}

wchar_t *wcspbrk(const wchar_t *s, const wchar_t *accept) {
	for (; *s; s++)
		if (wcschr(accept, *s))
			return (wchar_t *)s;
	return 0;
}

size_t wcsspn(const wchar_t *s, const wchar_t *accept) {
	size_t n = 0;
	while (s[n] && wcschr(accept, s[n]))
		n++;
	return n;
}

size_t wcscspn(const wchar_t *s, const wchar_t *reject) {
	size_t n = 0;
	while (s[n] && !wcschr(reject, s[n]))
		n++;
	return n;
}

wchar_t *wcsstr(const wchar_t *haystack, const wchar_t *needle) {
	size_t n = wcslen(needle);
	if (n == 0)
		return (wchar_t *)haystack;
	for (; *haystack; haystack++)
		if (*haystack == *needle && wcsncmp(haystack, needle, n) == 0)
			return (wchar_t *)haystack;
	return 0;
}

wchar_t *wcstok(wchar_t *__restrict s, const wchar_t *__restrict delim,
    wchar_t **__restrict last) {
	wchar_t *p = s ? s : *last;
	if (p == 0)
		return 0;
	p += wcsspn(p, delim);
	if (*p == 0) {
		*last = p;
		return 0;
	}
	wchar_t *end = p + wcscspn(p, delim);
	if (*end != 0)
		*end++ = 0;
	*last = end;
	return p;
}

wchar_t *wcsdup(const wchar_t *s) {
	size_t n = wcslen(s) + 1;
	wchar_t *p = malloc(n * sizeof(wchar_t));
	if (p == 0)
		return 0;
	return wmemcpy(p, s, n);
}

size_t wcslcpy(wchar_t *dst, const wchar_t *src, size_t siz) {
	size_t n = wcslen(src);
	if (siz != 0) {
		size_t copy = n < siz - 1 ? n : siz - 1;
		wmemcpy(dst, src, copy);
		dst[copy] = 0;
	}
	return n;
}

size_t wcslcat(wchar_t *dst, const wchar_t *src, size_t siz) {
	size_t dlen = wcslen(dst);
	size_t n = wcslen(src);
	if (dlen < siz) {
		size_t copy = n < siz - dlen - 1 ? n : siz - dlen - 1;
		wmemcpy(dst + dlen, src, copy);
		dst[dlen + copy] = 0;
	}
	return dlen + n;
}

wchar_t *wmemchr(const wchar_t *s, wchar_t c, size_t n) {
	for (size_t i = 0; i < n; i++)
		if (s[i] == c)
			return (wchar_t *)(s + i);
	return 0;
}

int wmemcmp(const wchar_t *a, const wchar_t *b, size_t n) {
	for (size_t i = 0; i < n; i++)
		if (a[i] != b[i])
			return (a[i] > b[i]) - (a[i] < b[i]);
	return 0;
}

wchar_t *wmemcpy(wchar_t *__restrict d, const wchar_t *__restrict s, size_t n) {
	for (size_t i = 0; i < n; i++)
		d[i] = s[i];
	return d;
}

wchar_t *wmemmove(wchar_t *d, const wchar_t *s, size_t n) {
	if (d < s) {
		for (size_t i = 0; i < n; i++)
			d[i] = s[i];
	} else {
		for (size_t i = n; i > 0; i--)
			d[i - 1] = s[i - 1];
	}
	return d;
}

wchar_t *wmemset(wchar_t *d, wchar_t c, size_t n) {
	for (size_t i = 0; i < n; i++)
		d[i] = c;
	return d;
}

/* ---------------- 多字节 <-> 宽字符（C 或 C.UTF-8） ---------------- */

wint_t btowc(int c) {
	if (c == EOF || c < 0 || c > 0xff)
		return WEOF;
	if (!__forma_locale_is_utf8())
		return (wint_t)(unsigned char)c;
	return c < 0x80 ? (wint_t)c : WEOF;
}

int wctob(wint_t c) {
	if (c == WEOF)
		return EOF;
	if (!__forma_locale_is_utf8())
		return (c <= 0xff) ? (int)(unsigned char)c : EOF;
	return (c < 0x80) ? (int)c : EOF;
}

int mbsinit(const mbstate_t *ps) {
	return ps == 0 || ps->__count == 0;
}

/* UTF-8 解码：ps->__count 是还需要的续字节数，ps->__value 低 21 位是已累积
 * 码位、高 8 位是序列总长度（用于 overlong 校验）。 */
static size_t utf8_mbrtowc(wchar_t *pwc, const char *s, size_t n,
    mbstate_t *ps) {
	mbstate_t local = {0, 0};
	if (ps == 0)
		ps = &local;
	size_t used = 0;
	unsigned int len = ps->__value >> 24;
	unsigned int value = ps->__value & 0x1FFFFFu;
	unsigned int need = ps->__count;

	if (need == 0) {
		if (n == 0)
			return (size_t)-2;
		unsigned char b = (unsigned char)s[0];
		used = 1;
		if (b < 0x80) {
			if (pwc)
				*pwc = (wchar_t)b;
			return b == 0 ? 0 : 1;
		}
		if (b >= 0xC2 && b <= 0xDF) {
			len = 2;
			value = b & 0x1F;
			need = 1;
		} else if (b >= 0xE0 && b <= 0xEF) {
			len = 3;
			value = b & 0x0F;
			need = 2;
		} else if (b >= 0xF0 && b <= 0xF4) {
			len = 4;
			value = b & 0x07;
			need = 3;
		} else {
			errno = EILSEQ;
			return (size_t)-1;
		}
	}

	while (need > 0) {
		if (used >= n) {
			ps->__count = need;
			ps->__value = (len << 24) | value;
			return (size_t)-2;
		}
		unsigned char b = (unsigned char)s[used++];
		if ((b & 0xC0) != 0x80) {
			ps->__count = 0;
			ps->__value = 0;
			errno = EILSEQ;
			return (size_t)-1;
		}
		value = (value << 6) | (b & 0x3F);
		need--;
	}

	ps->__count = 0;
	ps->__value = 0;
	if ((len == 2 && value < 0x80) || (len == 3 && value < 0x800) ||
	    (len == 4 && value < 0x10000) || value > 0x10FFFF ||
	    (value >= 0xD800 && value <= 0xDFFF)) {
		errno = EILSEQ;
		return (size_t)-1;
	}
	if (pwc)
		*pwc = (wchar_t)value;
	return used;
}

size_t mbrtowc(wchar_t *__restrict pwc, const char *__restrict s, size_t n,
    mbstate_t *__restrict ps) {
	if (s == 0) {
		if (ps != 0) {
			ps->__count = 0;
			ps->__value = 0;
		}
		if (pwc)
			*pwc = 0;
		return 0;
	}
	if (__forma_locale_is_utf8())
		return utf8_mbrtowc(pwc, s, n, ps);
	if (n == 0)
		return (size_t)-2;
	unsigned char b = (unsigned char)s[0];
	if (pwc)
		*pwc = (wchar_t)b;
	return b == 0 ? 0 : 1;
}

size_t mbrlen(const char *__restrict s, size_t n, mbstate_t *__restrict ps) {
	return mbrtowc(0, s, n, ps);
}

size_t wcrtomb(char *__restrict s, wchar_t wc, mbstate_t *__restrict ps) {
	(void)ps;
	if (s == 0)
		return 1;
	if (!__forma_locale_is_utf8()) {
		if (wc > 0xff) {
			errno = EILSEQ;
			return (size_t)-1;
		}
		s[0] = (char)(unsigned char)wc;
		return 1;
	}
	unsigned int v = (unsigned int)wc;
	if (v > 0x10FFFF || (v >= 0xD800 && v <= 0xDFFF)) {
		errno = EILSEQ;
		return (size_t)-1;
	}
	if (v < 0x80) {
		s[0] = (char)v;
		return 1;
	}
	if (v < 0x800) {
		s[0] = (char)(0xC0 | (v >> 6));
		s[1] = (char)(0x80 | (v & 0x3F));
		return 2;
	}
	if (v < 0x10000) {
		s[0] = (char)(0xE0 | (v >> 12));
		s[1] = (char)(0x80 | ((v >> 6) & 0x3F));
		s[2] = (char)(0x80 | (v & 0x3F));
		return 3;
	}
	s[0] = (char)(0xF0 | (v >> 18));
	s[1] = (char)(0x80 | ((v >> 12) & 0x3F));
	s[2] = (char)(0x80 | ((v >> 6) & 0x3F));
	s[3] = (char)(0x80 | (v & 0x3F));
	return 4;
}

size_t mbsrtowcs(wchar_t *__restrict dst, const char **__restrict src,
    size_t len, mbstate_t *__restrict ps) {
	const char *s = *src;
	size_t n = 0;
	size_t rem = strlen(s);
	if (dst == 0) {
		while (rem > 0) {
			wchar_t wc;
			size_t r = mbrtowc(&wc, s, rem < 4 ? rem : 4, ps);
			if (r == (size_t)-1 || r == (size_t)-2)
				return (size_t)-1;
			s += r;
			rem -= r;
			n++;
		}
		return n;
	}
	while (n < len) {
		wchar_t wc;
		if (rem == 0) {
			dst[n] = 0;
			*src = 0;
			return n;
		}
		size_t r = mbrtowc(&wc, s, rem < 4 ? rem : 4, ps);
		if (r == (size_t)-1)
			return (size_t)-1;
		if (r == (size_t)-2) {
			*src = s;
			return n;
		}
		if (r == 0) {
			dst[n] = 0;
			*src = 0;
			return n;
		}
		dst[n++] = wc;
		s += r;
		rem -= r;
	}
	*src = s;
	return n;
}

size_t wcsrtombs(char *__restrict dst, const wchar_t **__restrict src,
    size_t len, mbstate_t *__restrict ps) {
	const wchar_t *s = *src;
	size_t n = 0;
	while (1) {
		if (dst == 0) {
			if (s[n] == 0)
				return n;
			char tmp[8];
			if (wcrtomb(tmp, s[n], ps) == (size_t)-1)
				return (size_t)-1;
			n++;
			continue;
		}
		if (s[n] == 0) {
			dst[n] = 0;
			*src = 0;
			return n;
		}
		char tmp[8];
		size_t r = wcrtomb(tmp, s[n], ps);
		if (r == (size_t)-1)
			return (size_t)-1;
		if (n + r > len)
			break;
		for (size_t i = 0; i < r; i++)
			dst[n + i] = tmp[i];
		n += r;
	}
	*src = s;
	return n;
}

size_t mbstowcs(wchar_t *__restrict dst, const char *__restrict src,
    size_t len) {
	const char *s = src;
	return mbsrtowcs(dst, &s, len, 0);
}

size_t mbsnrtowcs(wchar_t *__restrict dst, const char **__restrict src,
    size_t nms, size_t len, mbstate_t *__restrict ps) {
	const char *s = *src;
	size_t consumed = 0, out = 0;
	if (dst == 0) {
		size_t total = 0;
		while (consumed < nms) {
			wchar_t wc;
			size_t r = mbrtowc(&wc, s + consumed, nms - consumed, ps);
			if (r == (size_t)-1)
				return (size_t)-1;
			if (r == (size_t)-2 || r == 0)
				break;
			consumed += r;
			total++;
		}
		return total;
	}
	while (consumed < nms && out < len) {
		wchar_t wc;
		size_t r = mbrtowc(&wc, s + consumed, nms - consumed, ps);
		if (r == (size_t)-1)
			return (size_t)-1;
		if (r == (size_t)-2) {
			*src = s + consumed;
			return out;
		}
		if (r == 0) {
			dst[out] = 0;
			*src = 0;
			return out;
		}
		dst[out++] = wc;
		consumed += r;
	}
	*src = s + consumed;
	return out;
}

size_t wcsnrtombs(char *__restrict dst, const wchar_t **__restrict src,
    size_t nwc, size_t len, mbstate_t *__restrict ps) {
	const wchar_t *s = *src;
	size_t consumed = 0, out = 0;
	while (consumed < nwc) {
		if (s[consumed] == 0) {
			if (dst != 0) {
				dst[out] = 0;
				*src = 0;
				return out;
			}
			break;
		}
		char tmp[8];
		size_t r = wcrtomb(tmp, s[consumed], ps);
		if (r == (size_t)-1)
			return (size_t)-1;
		if (dst == 0) {
			out += r;
			consumed++;
			continue;
		}
		if (out + r > len)
			break;
		for (size_t i = 0; i < r; i++)
			dst[out + i] = tmp[i];
		out += r;
		consumed++;
	}
	*src = s + consumed;
	return out;
}

size_t wcstombs(char *__restrict dst, const wchar_t *__restrict src,
    size_t len) {
	const wchar_t *s = src;
	return wcsrtombs(dst, &s, len, 0);
}

int mbtowc(wchar_t *__restrict pwc, const char *__restrict s, size_t n) {
	if (s == 0)
		return 0;
	mbstate_t st = {0, 0};
	size_t r = mbrtowc(pwc, s, n, &st);
	if (r == (size_t)-1 || r == (size_t)-2)
		return -1;
	return (int)r;
}

int wctomb(char *s, wchar_t wc) {
	if (s == 0)
		return 0;
	mbstate_t st = {0, 0};
	size_t r = wcrtomb(s, wc, &st);
	return r == (size_t)-1 ? -1 : (int)r;
}

int mblen(const char *s, size_t n) {
	if (s == 0)
		return 0;
	mbstate_t st = {0, 0};
	size_t r = mbrtowc(0, s, n, &st);
	if (r == (size_t)-1 || r == (size_t)-2)
		return -1;
	return (int)r;
}

/* ---------------- 宽字符数值转换 ---------------- */

static int wide_digit(wchar_t c) {
	if (c >= L'0' && c <= L'9')
		return (int)(c - L'0');
	if (c >= L'a' && c <= L'z')
		return (int)(c - L'a') + 10;
	if (c >= L'A' && c <= L'Z')
		return (int)(c - L'A') + 10;
	return 99;
}

static unsigned long long wide_strtoull(const wchar_t *s, wchar_t **end,
    int base, int *overflow) {
	const wchar_t *p = s;
	while (*p == L' ' || (*p >= L'\t' && *p <= L'\r'))
		p++;
	int neg = 0;
	if (*p == L'+' || *p == L'-') {
		neg = (*p == L'-');
		p++;
	}
	if ((base == 0 || base == 16) && p[0] == L'0' &&
	    (p[1] == L'x' || p[1] == L'X') && wide_digit(p[2]) < 16) {
		base = 16;
		p += 2;
	} else if (base == 0) {
		base = (p[0] == L'0') ? 8 : 10;
	}
	*overflow = 0;
	if (base < 2 || base > 36) {
		errno = EINVAL;
		if (end)
			*end = (wchar_t *)s;
		return 0;
	}
	unsigned long long v = 0;
	int any = 0;
	for (;; p++) {
		int d = wide_digit(*p);
		if (d >= base)
			break;
		any = 1;
		if (v > (ULLONG_MAX - (unsigned long long)d) / (unsigned long long)base) {
			*overflow = 1;
		} else {
			v = v * (unsigned long long)base + (unsigned long long)d;
		}
	}
	if (!any) {
		if (end)
			*end = (wchar_t *)s;
		return 0;
	}
	if (end)
		*end = (wchar_t *)p;
	if (*overflow)
		return neg ? (unsigned long long)LLONG_MIN : ULLONG_MAX;
	return neg ? (unsigned long long)(-(long long)v) : v;
}

unsigned long long wcstoull(const wchar_t *__restrict s,
    wchar_t **__restrict end, int base) {
	int overflow = 0;
	unsigned long long v = wide_strtoull(s, end, base, &overflow);
	if (overflow) {
		errno = ERANGE;
		return ULLONG_MAX;
	}
	return v;
}

long long wcstoll(const wchar_t *__restrict s, wchar_t **__restrict end, int base) {
	int overflow = 0;
	unsigned long long v = wide_strtoull(s, end, base, &overflow);
	if (overflow) {
		errno = ERANGE;
		return (long long)v;
	}
	return (long long)v;
}

unsigned long wcstoul(const wchar_t *__restrict s, wchar_t **__restrict end,
    int base) {
	int overflow = 0;
	unsigned long long v = wide_strtoull(s, end, base, &overflow);
	if (!overflow && v > ULONG_MAX)
		overflow = 1;
	if (overflow) {
		errno = ERANGE;
		return ULONG_MAX;
	}
	return (unsigned long)v;
}

long wcstol(const wchar_t *__restrict s, wchar_t **__restrict end, int base) {
	int overflow = 0;
	unsigned long long v = wide_strtoull(s, end, base, &overflow);
	long long sv = (long long)v;
	if (overflow || sv > LONG_MAX || sv < LONG_MIN) {
		errno = ERANGE;
		return (sv < 0) ? LONG_MIN : LONG_MAX;
	}
	return (long)sv;
}

static char *wide_to_narrow(const wchar_t *s) {
	size_t n = wcslen(s);
	char *buf = malloc(n + 1);
	if (buf == 0)
		return 0;
	for (size_t i = 0; i < n; i++)
		buf[i] = (s[i] <= 0xff) ? (char)(unsigned char)s[i] : ' ';
	buf[n] = 0;
	return buf;
}

double wcstod(const wchar_t *__restrict s, wchar_t **__restrict end) {
	char *buf = wide_to_narrow(s);
	if (buf == 0) {
		if (end)
			*end = (wchar_t *)s;
		return 0.0;
	}
	char *e = 0;
	double v = strtod(buf, &e);
	if (end)
		*end = (wchar_t *)(s + (e ? (size_t)(e - buf) : 0));
	free(buf);
	return v;
}

float wcstof(const wchar_t *__restrict s, wchar_t **__restrict end) {
	char *buf = wide_to_narrow(s);
	if (buf == 0) {
		if (end)
			*end = (wchar_t *)s;
		return 0.0f;
	}
	char *e = 0;
	float v = strtof(buf, &e);
	if (end)
		*end = (wchar_t *)(s + (e ? (size_t)(e - buf) : 0));
	free(buf);
	return v;
}

long double wcstold(const wchar_t *__restrict s, wchar_t **__restrict end) {
	char *buf = wide_to_narrow(s);
	if (buf == 0) {
		if (end)
			*end = (wchar_t *)s;
		return 0.0L;
	}
	char *e = 0;
	long double v = strtold(buf, &e);
	if (end)
		*end = (wchar_t *)(s + (e ? (size_t)(e - buf) : 0));
	free(buf);
	return v;
}
