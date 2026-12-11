/* FormaOS C 运行时：宽字符 scanf 家族（C locale）。
 *
 * 语义：宽 scanf 的 %c/%s/%[ 写入 wchar_t*（与 C11 7.29.2 一致），数值转换
 * 复用 wcstol/wcstod 家族。输入源抽象同时支持宽字符串（swscanf）与
 * FILE*（fwscanf，通过 fgetwc 逐字符读取）。
 *
 * 与窄 scanf 一样：数值 token 会先按宽度收集，再由 wcsto* 消费；两者之差
 * （合法前缀之后的字符）通过本地回退栈保留给同一格式串的后续转换，函数
 * 返回前再把剩余字节/字符还给流（可 seek 的流用相对回退）。
 */
#include <limits.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

struct wsrc {
	const wchar_t *str;
	size_t pos;
	FILE *file;
	size_t consumed;
	wchar_t push[600];
	int npush;
};

static int wsrc_get(struct wsrc *s) {
	if (s->npush > 0)
		return s->push[--s->npush];
	if (s->file != 0) {
		wint_t wc = fgetwc(s->file);
		if (wc == WEOF)
			return WEOF;
		s->consumed++;
		return (int)wc;
	}
	wchar_t wc = s->str[s->pos];
	if (wc == 0)
		return WEOF;
	s->pos++;
	return (int)wc;
}

static void wsrc_unget(struct wsrc *s, int wc) {
	if (wc == WEOF)
		return;
	if (s->npush < (int)(sizeof(s->push) / sizeof(s->push[0])))
		s->push[s->npush++] = (wchar_t)wc;
}

static void wsrc_pushback(struct wsrc *s, const wchar_t *buf, int n) {
	while (n > 0)
		wsrc_unget(s, buf[--n]);
}

static size_t wsrc_tell(const struct wsrc *s) {
	size_t n = s->file != 0 ? s->consumed : s->pos;
	return n >= (size_t)s->npush ? n - (size_t)s->npush : 0;
}

static int wis_space(int c) {
	return c == L' ' || (c >= L'\t' && c <= L'\r');
}

struct wscanset {
	unsigned char bits[32];
};

static void wscanset_set(struct wscanset *set, int c) {
	if (c >= 0 && c < 256)
		set->bits[c >> 3] |= (unsigned char)(1u << (c & 7));
}

static int wscanset_has(const struct wscanset *set, int c) {
	return c >= 0 && c < 256 && (set->bits[c >> 3] & (1u << (c & 7))) != 0;
}

static int wcollect_token(struct wsrc *s, wchar_t *buf, int cap, int width) {
	int remaining = width > 0 ? width : INT_MAX;
	int n = 0;
	while (remaining > 0) {
		int c = wsrc_get(s);
		if (c == WEOF)
			break;
		if (n >= cap - 1) {
			wsrc_unget(s, c);
			break;
		}
		buf[n++] = (wchar_t)c;
		remaining--;
	}
	buf[n] = 0;
	return n;
}

static int wscan_core(struct wsrc *s, const wchar_t *fmt, va_list ap) {
	int assigned = 0;
	const wchar_t *f = fmt;

	while (*f) {
		if (wis_space((int)*f)) {
			int c;
			while ((c = wsrc_get(s)) != WEOF && wis_space(c))
				;
			wsrc_unget(s, c);
			f++;
			continue;
		}
		if (*f != L'%') {
			int c = wsrc_get(s);
			if (c != (int)*f) {
				wsrc_unget(s, c);
				break;
			}
			f++;
			continue;
		}
		f++;
		if (*f == L'%') {
			int c = wsrc_get(s);
			if (c != L'%') {
				wsrc_unget(s, c);
				break;
			}
			f++;
			continue;
		}

		int suppress = 0;
		if (*f == L'*') {
			suppress = 1;
			f++;
		}
		int width = 0;
		while (*f >= L'0' && *f <= L'9') {
			width = width * 10 + (int)(*f - L'0');
			f++;
		}
		int len = 0;
		if (*f == L'h') {
			len = 3;
			f++;
			if (*f == L'h') {
				len = 4;
				f++;
			}
		} else if (*f == L'l') {
			len = 1;
			f++;
			if (*f == L'l') {
				len = 2;
				f++;
			}
		} else if (*f == L'L') {
			len = 5;
			f++;
		} else if (*f == L'j' || *f == L'z' || *f == L't') {
			len = 6;
			f++;
		}

		wchar_t conv = *f;
		if (conv == 0)
			break;
		f++;

		if (conv != L'c' && conv != L'n' && conv != L'[') {
			int c;
			while ((c = wsrc_get(s)) != WEOF && wis_space(c))
				;
			wsrc_unget(s, c);
		}

		if (conv == L'n') {
			ptrdiff_t count = (ptrdiff_t)wsrc_tell(s);
			if (!suppress) {
				if (len == 1 || len == 6)
					*va_arg(ap, long *) = (long)count;
				else if (len == 2)
					*va_arg(ap, long long *) = (long long)count;
				else if (len == 3)
					*va_arg(ap, short *) = (short)count;
				else if (len == 4)
					*va_arg(ap, signed char *) = (signed char)count;
				else
					*va_arg(ap, int *) = (int)count;
			}
			continue;
		}

		if (conv == L'c') {
			int n = width ? width : 1;
			int i = 0;
			wchar_t *dst = suppress ? 0 : va_arg(ap, wchar_t *);
			for (; i < n; i++) {
				int c = wsrc_get(s);
				if (c == WEOF)
					break;
				if (dst)
					dst[i] = (wchar_t)c;
			}
			if (i > 0 && !suppress)
				assigned++;
			continue;
		}

		if (conv == L's' || conv == L'[') {
			struct wscanset set;
			int negate = 0;
			if (conv == L'[') {
				memset(&set, 0, sizeof(set));
				if (*f == L'^') {
					negate = 1;
					f++;
				}
				if (*f == L']')
					wscanset_set(&set, L']'), f++;
				for (; *f && *f != L']'; f++) {
					if (f[1] == L'-' && f[2] && f[2] != L']') {
						int lo = (int)*f;
						int hi = (int)f[2];
						for (int ch = lo; ch <= hi; ch++)
							wscanset_set(&set, ch);
						f += 2;
					} else {
						wscanset_set(&set, (int)*f);
					}
				}
				if (*f == L']')
					f++;
			}
			int maxn = width ? width : INT_MAX;
			wchar_t *dst = suppress ? 0 : va_arg(ap, wchar_t *);
			int i = 0;
			while (i < maxn) {
				int c = wsrc_get(s);
				if (c == WEOF) {
					wsrc_unget(s, c);
					break;
				}
				int ok = conv == L's' ? !wis_space(c) : wscanset_has(&set, c);
				if (negate && conv == L'[')
					ok = !ok;
				if (!ok) {
					wsrc_unget(s, c);
					break;
				}
				if (dst)
					dst[i] = (wchar_t)c;
				i++;
			}
			if (dst && i == 0)
				goto done;
			if (dst) {
				dst[i] = 0;
				assigned++;
			}
			continue;
		}

		if (conv == L'f' || conv == L'e' || conv == L'g' || conv == L'a' ||
		    conv == L'E' || conv == L'G' || conv == L'A') {
			wchar_t buf[512];
			int tlen = wcollect_token(s, buf, 512, width);
			if (tlen == 0)
				goto done;
			wchar_t *end = 0;
			if (len == 5) {
				long double v = wcstold(buf, &end);
				if (end == buf) {
					wsrc_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					*va_arg(ap, long double *) = v;
					assigned++;
				}
			} else if (len == 1 || len == 2) {
				double v = wcstod(buf, &end);
				if (end == buf) {
					wsrc_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					*va_arg(ap, double *) = v;
					assigned++;
				}
			} else {
				float v = wcstof(buf, &end);
				if (end == buf) {
					wsrc_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					*va_arg(ap, float *) = v;
					assigned++;
				}
			}
			wsrc_pushback(s, end, tlen - (int)(end - buf));
			continue;
		}

		if (conv == L'd' || conv == L'i' || conv == L'o' || conv == L'u' ||
		    conv == L'x' || conv == L'X') {
			wchar_t buf[512];
			int tlen = wcollect_token(s, buf, 512, width);
			if (tlen == 0)
				goto done;
			int base = 10;
			int is_unsigned = conv == L'u' || conv == L'o' || conv == L'x' ||
			    conv == L'X';
			if (conv == L'i')
				base = 0;
			else if (conv == L'o')
				base = 8;
			else if (conv == L'x' || conv == L'X')
				base = 16;
			wchar_t *end = 0;
			if (is_unsigned || len == 2 || len == 6) {
				unsigned long long v = wcstoull(buf, &end, base);
				if (end == buf) {
					wsrc_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					if (len == 1 || len == 6)
						*va_arg(ap, unsigned long *) = (unsigned long)v;
					else if (len == 2)
						*va_arg(ap, unsigned long long *) = v;
					else if (len == 3)
						*va_arg(ap, unsigned short *) = (unsigned short)v;
					else if (len == 4)
						*va_arg(ap, unsigned char *) = (unsigned char)v;
					else
						*va_arg(ap, unsigned int *) = (unsigned int)v;
					assigned++;
				}
			} else {
				long long v = wcstoll(buf, &end, base);
				if (end == buf) {
					wsrc_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					if (len == 1 || len == 6)
						*va_arg(ap, long *) = (long)v;
					else if (len == 2)
						*va_arg(ap, long long *) = v;
					else if (len == 3)
						*va_arg(ap, short *) = (short)v;
					else if (len == 4)
						*va_arg(ap, signed char *) = (signed char)v;
					else
						*va_arg(ap, int *) = (int)v;
					assigned++;
				}
			}
			wsrc_pushback(s, end, tlen - (int)(end - buf));
			continue;
		}

		goto done;
	}

done:
	if (s->file != 0 && s->npush > 1) {
		/* 宽流无法用 fseek 精确回退“宽字符”数（字节数依赖编码）；
		 * C locale 下一字符一字节，可以按字节回退。 */
		if (fseeko(s->file, -(off_t)s->npush, SEEK_CUR) == 0) {
			s->npush = 0;
		}
	}
	if (assigned == 0 && s->file == 0 && s->str[0] == 0)
		return WEOF;
	return assigned;
}

int vfwscanf(FILE *__restrict fp, const wchar_t *__restrict fmt, va_list ap) {
	struct wsrc s = {.file = fp};
	return wscan_core(&s, fmt, ap);
}

int fwscanf(FILE *__restrict fp, const wchar_t *__restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vfwscanf(fp, fmt, ap);
	va_end(ap);
	return n;
}

int vswscanf(const wchar_t *__restrict str, const wchar_t *__restrict fmt,
    va_list ap) {
	struct wsrc s = {.str = str};
	return wscan_core(&s, fmt, ap);
}

int swscanf(const wchar_t *__restrict str, const wchar_t *__restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vswscanf(str, fmt, ap);
	va_end(ap);
	return n;
}

int wscanf(const wchar_t *__restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vfwscanf(stdin, fmt, ap);
	va_end(ap);
	return n;
}

int vwscanf(const wchar_t *__restrict fmt, va_list ap) {
	return vfwscanf(stdin, fmt, ap);
}
