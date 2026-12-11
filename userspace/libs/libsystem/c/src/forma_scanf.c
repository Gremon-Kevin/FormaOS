/* FormaOS C 运行时：scanf 家族（vsscanf / vfscanf / vscanf 与包装）。
 *
 * 覆盖 C99 的常用转换：
 *   %d %i %o %u %x %X %c %s %[ %f %e %g %a %n %%
 *   长度修饰 hh h l ll j z t L，宽度，`*` 抑制赋值。
 * 数值转换复用 strto* 家族（先按宽度把候选串复制到临时缓冲）。
 *
 * 输入源抽象：字符串（sscanf）与 FILE*（fscanf）。FILE 版本用
 * fgetc/ungetc，所以与流式读取语义一致（不会一次读完整份输入）。
 *
 * 限制：不支持 `%p`；`%[` 只做字节级集合匹配（C locale）。
 */
#include <ctype.h>
#include <limits.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct src {
	const char *str;
	size_t pos;
	FILE *file;
	size_t consumed;
	unsigned char push[600];
	int npush;
};

static int src_get(struct src *s) {
	if (s->npush > 0)
		return s->push[--s->npush];
	if (s->file != 0) {
		int c = fgetc(s->file);
		if (c != EOF)
			s->consumed++;
		return c;
	}
	int c = (unsigned char)s->str[s->pos];
	if (c == 0)
		return EOF;
	s->pos++;
	return c;
}

static size_t src_tell(const struct src *s) {
	size_t n = s->file != 0 ? s->consumed : s->pos;
	return n >= (size_t)s->npush ? n - (size_t)s->npush : 0;
}

static void src_unget(struct src *s, int c) {
	if (c == EOF)
		return;
	if (s->npush < (int)sizeof(s->push))
		s->push[s->npush++] = (unsigned char)c;
}

static void src_pushback(struct src *s, const char *buf, int n) {
	while (n > 0)
		src_unget(s, (unsigned char)buf[--n]);
}

static int is_space_ch(int c) {
	return c == ' ' || (c >= '\t' && c <= '\r');
}

struct scanset {
	unsigned char bits[32];
};

static void scanset_set(struct scanset *set, int c) {
	if (c >= 0 && c < 256)
		set->bits[c >> 3] |= (unsigned char)(1u << (c & 7));
}

static int scanset_has(const struct scanset *set, int c) {
	return c >= 0 && c < 256 && (set->bits[c >> 3] & (1u << (c & 7))) != 0;
}

/* 按宽度把最多 width 个字符复制到临时缓冲（用于 strto*）。 */
static int collect_token(struct src *s, char *buf, int cap, int width) {
	int remaining = width > 0 ? width : INT_MAX;
	int n = 0;
	while (remaining > 0) {
		int c = src_get(s);
		if (c == EOF)
			break;
		if (n >= cap - 1) {
			src_unget(s, c);
			break;
		}
		buf[n++] = (char)c;
		remaining--;
	}
	buf[n] = 0;
	return n;
}

static int scan_core(struct src *s, const char *restrict fmt, va_list ap) {
	int assigned = 0;

	while (*fmt) {
		if (is_space_ch((unsigned char)*fmt)) {
			int c;
			while ((c = src_get(s)) != EOF && is_space_ch(c))
				;
			src_unget(s, c);
			fmt++;
			continue;
		}
		if (*fmt != '%') {
			int c = src_get(s);
			if (c != (unsigned char)*fmt) {
				src_unget(s, c);
				break;
			}
			fmt++;
			continue;
		}
		fmt++;
		if (*fmt == '%') {
			int c = src_get(s);
			if (c != '%') {
				src_unget(s, c);
				break;
			}
			fmt++;
			continue;
		}

		int suppress = 0;
		if (*fmt == '*') {
			suppress = 1;
			fmt++;
		}
		int width = 0;
		while (*fmt >= '0' && *fmt <= '9') {
			width = width * 10 + (*fmt - '0');
			fmt++;
		}
		int len = 0; /* 0=int, 1=l, 2=ll, 3=h, 4=hh, 5=L, 6=j/z/t */
		if (*fmt == 'h') {
			len = 3;
			fmt++;
			if (*fmt == 'h') {
				len = 4;
				fmt++;
			}
		} else if (*fmt == 'l') {
			len = 1;
			fmt++;
			if (*fmt == 'l') {
				len = 2;
				fmt++;
			}
		} else if (*fmt == 'L') {
			len = 5;
			fmt++;
		} else if (*fmt == 'j' || *fmt == 'z' || *fmt == 't') {
			len = 6;
			fmt++;
		}

		char conv = *fmt;
		if (conv == 0)
			break;
		fmt++;

		if (conv != 'c' && conv != 'n' && conv != '[') {
			int c;
			while ((c = src_get(s)) != EOF && is_space_ch(c))
				;
			src_unget(s, c);
		}

		if (conv == 'n') {
			ptrdiff_t count = (ptrdiff_t)src_tell(s);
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

		if (conv == 'c') {
			int n = width ? width : 1;
			int i = 0;
			char *dst = suppress ? 0 : va_arg(ap, char *);
			for (; i < n; i++) {
				int c = src_get(s);
				if (c == EOF)
					break;
				if (dst)
					dst[i] = (char)c;
			}
			if (i > 0 && !suppress)
				assigned++;
			continue;
		}

		if (conv == 's' || conv == '[') {
			struct scanset set;
			int negate = 0;
			if (conv == '[') {
				memset(&set, 0, sizeof(set));
				if (*fmt == '^') {
					negate = 1;
					fmt++;
				}
				if (*fmt == ']')
					scanset_set(&set, ']'), fmt++;
				for (; *fmt && *fmt != ']'; fmt++) {
					if (fmt[1] == '-' && fmt[2] && fmt[2] != ']') {
						int lo = (unsigned char)*fmt;
						int hi = (unsigned char)fmt[2];
						for (int ch = lo; ch <= hi; ch++)
							scanset_set(&set, ch);
						fmt += 2;
					} else {
						scanset_set(&set, (unsigned char)*fmt);
					}
				}
				if (*fmt == ']')
					fmt++;
			}
			int maxn = width ? width : INT_MAX;
			char *dst = suppress ? 0 : va_arg(ap, char *);
			int i = 0;
			while (i < maxn) {
				int c = src_get(s);
				if (c == EOF) {
					src_unget(s, c);
					break;
				}
				int ok = conv == 's' ? !is_space_ch(c) : scanset_has(&set, c);
				if (negate && conv == '[')
					ok = !ok;
				if (!ok) {
					src_unget(s, c);
					break;
				}
				if (dst)
					dst[i] = (char)c;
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

		if (conv == 'f' || conv == 'e' || conv == 'g' || conv == 'a' ||
		    conv == 'E' || conv == 'G' || conv == 'A') {
			char buf[512];
			int tlen = collect_token(s, buf, sizeof(buf), width);
			if (tlen == 0)
				goto done;
			char *end = 0;
			if (len == 5) {
				long double v = strtold(buf, &end);
				if (end == buf) {
					src_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					*va_arg(ap, long double *) = v;
					assigned++;
				}
			} else if (len == 1 || len == 2) {
				double v = strtod(buf, &end);
				if (end == buf) {
					src_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					*va_arg(ap, double *) = v;
					assigned++;
				}
			} else {
				float v = strtof(buf, &end);
				if (end == buf) {
					src_pushback(s, buf, tlen);
					goto done;
				}
				if (!suppress) {
					*va_arg(ap, float *) = v;
					assigned++;
				}
			}
			src_pushback(s, end, tlen - (int)(end - buf));
		}

		if (conv == 'd' || conv == 'i' || conv == 'o' || conv == 'u' ||
		    conv == 'x' || conv == 'X') {
			char buf[512];
			int tlen = collect_token(s, buf, sizeof(buf), width);
			if (tlen == 0)
				goto done;
			int base = 10;
			int is_unsigned = conv == 'u' || conv == 'o' || conv == 'x' ||
			    conv == 'X';
			if (conv == 'i')
				base = 0;
			else if (conv == 'o')
				base = 8;
			else if (conv == 'x' || conv == 'X')
				base = 16;
			char *end = 0;
			if (is_unsigned || len == 2 || len == 6) {
				unsigned long long v = strtoull(buf, &end, base);
				if (end == buf) {
					src_pushback(s, buf, tlen);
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
				long long v = strtoll(buf, &end, base);
				if (end == buf) {
					src_pushback(s, buf, tlen);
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
			src_pushback(s, end, tlen - (int)(end - buf));
			continue;
		}

		goto done;
	}

done:
	/* 把扫描时多读的字节还给流：scanf 的合法前缀可能短于整串 token，
	 * 剩余字节若不回退，后续 fgetc/fscanf 会跳过它们（%d 后紧跟 fgetc
	 * 读不到分隔符）。可 seek 的流用相对回退，管道/TTY 只在 1 字节时
	 * 用 ungetc。 */
	if (s->file != 0 && s->npush > 0) {
		if (fseeko(s->file, -(off_t)s->npush, SEEK_CUR) == 0) {
			s->npush = 0;
		} else if (s->npush == 1) {
			if (ungetc(s->push[0], s->file) != EOF)
				s->npush = 0;
		}
	}
	if (assigned == 0 && s->file == 0 && s->str[0] == '\0')
		return EOF;
	return assigned;
}

int vfscanf(FILE *restrict fp, const char *restrict fmt, va_list ap) {
	struct src s = {.file = fp};
	return scan_core(&s, fmt, ap);
}

int vsscanf(const char *restrict str, const char *restrict fmt, va_list ap) {
	struct src s = {.str = str};
	return scan_core(&s, fmt, ap);
}

int fscanf(FILE *restrict fp, const char *restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vfscanf(fp, fmt, ap);
	va_end(ap);
	return n;
}

int scanf(const char *restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vfscanf(stdin, fmt, ap);
	va_end(ap);
	return n;
}

int vscanf(const char *restrict fmt, va_list ap) { return vfscanf(stdin, fmt, ap); }

int sscanf(const char *restrict str, const char *restrict fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	int n = vsscanf(str, fmt, ap);
	va_end(ap);
	return n;
}
