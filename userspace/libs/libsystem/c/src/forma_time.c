/* FormaOS C 运行时：strftime / wcsftime / timespec_get（C locale）。
 *
 * 为什么自写：FreeBSD 的 strftime 依赖 xlocale 的 lc_time_T 表；我们只有
 * C locale，直接按 POSIX 的转换字符实现，月份/星期名用英文字面量，
 * 与 nl_langinfo 的返回值保持一致。
 *
 * 支持的转换：a A b B c C d D e F g G h H I j m M n p r R S s t T u U V w W
 * x X y Y z Z %。区域设置相关的扩展（E/O 修饰符）按无修饰处理。
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <wchar.h>

#include "forma_locale_priv.h"

static int lower_ascii(int c) {
	return c >= 'A' && c <= 'Z' ? c + ('a' - 'A') : c;
}

static int mod7(int v) {
	v %= 7;
	return v < 0 ? v + 7 : v;
}

static int mod12(int v) {
	v %= 12;
	return v < 0 ? v + 12 : v;
}

struct out {
	char *dst;
	size_t cap;
	size_t len;
	int overflow;
};

static void put(struct out *o, const char *s) {
	while (*s) {
		if (o->len + 1 < o->cap)
			o->dst[o->len] = *s;
		else
			o->overflow = 1;
		o->len++;
		s++;
	}
}

static void put_lower_str(struct out *o, const char *s) {
	while (*s) {
		char c[2] = {(char)lower_ascii((unsigned char)*s), 0};
		put(o, c);
		s++;
	}
}

static void putn(struct out *o, long v, int width, char pad) {	char buf[32];
	int n = 0;
	int neg = v < 0;
	unsigned long uv = neg ? (unsigned long)(-v) : (unsigned long)v;
	do {
		buf[n++] = (char)('0' + uv % 10);
		uv /= 10;
	} while (uv);
	int digits = n + (neg ? 1 : 0);
	for (int i = digits; i < width; i++)
		put(o, (char[]){pad, 0});
	if (neg)
		put(o, "-");
	while (n > 0)
		put(o, (char[]){buf[--n], 0});
}

static int day_of_year(const struct tm *tm) {
	static const int cum[12] = {0, 31, 59, 90, 120, 151, 181, 212, 243,
	    273, 304, 334};
	int y = tm->tm_year + 1900;
	int leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
	return cum[tm->tm_mon] + tm->tm_mday - 1 + (leap && tm->tm_mon >= 2);
}

static int iso_week(const struct tm *tm, int *iso_year) {
	/* ISO 8601 周编号：周四所在的周为第 1 周。 */
	int yday = day_of_year(tm);
	int wday = tm->tm_wday == 0 ? 7 : tm->tm_wday; /* 1..7 (Mon..Sun) */
	int week = (yday - wday + 10) / 7;
	int year = tm->tm_year + 1900;
	if (week < 1) {
		year--;
		int prev_leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
		week = (yday + (prev_leap ? 366 : 365) - wday + 10) / 7;
	} else if (week > 52) {
		int leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
		int days = leap ? 366 : 365;
		int next = (yday - wday + 10) / 7;
		if (next == 53) {
			int rem = days - yday;
			if (rem < 7 - wday + 3)
				week = 53;
			else {
				week = 1;
				year++;
			}
		}
	}
	*iso_year = year;
	return week;
}

static void fmt_out(struct out *o, const char *fmt, const struct tm *tm,
    const struct __forma_time_data *t, int depth) {
	for (const char *p = fmt; *p; p++) {
		if (*p != '%') {
			put(o, (char[]){*p, 0});
			continue;
		}
		p++;
		if (*p == 'E' || *p == 'O')
			p++;
		switch (*p) {
		case 'a':
			put(o, t->abday[mod7(tm->tm_wday)]);
			break;
		case 'A':
			put(o, t->day[mod7(tm->tm_wday)]);
			break;
		case 'b':
		case 'h':
			put(o, t->abmon[mod12(tm->tm_mon)]);
			break;
		case 'B':
			put(o, t->mon[mod12(tm->tm_mon)]);
			break;
		case 'c':
			if (depth < 3 && t->d_t_fmt[0] != '\0')
				fmt_out(o, t->d_t_fmt, tm, t, depth + 1);
			else {
				put(o, t->abday[mod7(tm->tm_wday)]);
				put(o, " ");
				put(o, t->abmon[mod12(tm->tm_mon)]);
				put(o, " ");
				putn(o, tm->tm_mday, 2, ' ');
				put(o, " ");
				putn(o, tm->tm_hour, 2, '0');
				put(o, ":");
				putn(o, tm->tm_min, 2, '0');
				put(o, ":");
				putn(o, tm->tm_sec, 2, '0');
				put(o, " ");
				putn(o, tm->tm_year + 1900, 4, '0');
			}
			break;
		case 'C':
			putn(o, (tm->tm_year + 1900) / 100, 2, '0');
			break;
		case 'd':
			putn(o, tm->tm_mday, 2, '0');
			break;
		case 'D':
			putn(o, tm->tm_mon + 1, 2, '0');
			put(o, "/");
			putn(o, tm->tm_mday, 2, '0');
			put(o, "/");
			putn(o, (tm->tm_year + 1900) % 100, 2, '0');
			break;
		case 'e':
			putn(o, tm->tm_mday, 2, ' ');
			break;
		case 'F':
			putn(o, tm->tm_year + 1900, 4, '0');
			put(o, "-");
			putn(o, tm->tm_mon + 1, 2, '0');
			put(o, "-");
			putn(o, tm->tm_mday, 2, '0');
			break;
		case 'g': {
			int iso;
			(void)iso_week(tm, &iso);
			putn(o, ((iso % 100) + 100) % 100, 2, '0');
			break;
		}
		case 'G': {
			int iso;
			(void)iso_week(tm, &iso);
			putn(o, iso, 4, '0');
			break;
		}
		case 'H':
			putn(o, tm->tm_hour, 2, '0');
			break;
		case 'I':
			putn(o, tm->tm_hour % 12 == 0 ? 12 : tm->tm_hour % 12, 2, '0');
			break;
		case 'j':
			putn(o, day_of_year(tm) + 1, 3, '0');
			break;
		case 'm':
			putn(o, tm->tm_mon + 1, 2, '0');
			break;
		case 'M':
			putn(o, tm->tm_min, 2, '0');
			break;
		case 'n':
			put(o, "\n");
			break;
		case 'p':
			put(o, tm->tm_hour < 12 ? t->am : t->pm);
			break;
		case 'P':
			put_lower_str(o, tm->tm_hour < 12 ? t->am : t->pm);
			break;
		case 'r':
			if (depth < 3 && t->t_fmt_ampm[0] != '\0')
				fmt_out(o, t->t_fmt_ampm, tm, t, depth + 1);
			else {
				putn(o, tm->tm_hour % 12 == 0 ? 12 : tm->tm_hour % 12,
				    2, '0');
				put(o, ":");
				putn(o, tm->tm_min, 2, '0');
				put(o, ":");
				putn(o, tm->tm_sec, 2, '0');
				put(o, " ");
				put(o, tm->tm_hour < 12 ? t->am : t->pm);
			}
			break;
		case 'R':
			putn(o, tm->tm_hour, 2, '0');
			put(o, ":");
			putn(o, tm->tm_min, 2, '0');
			break;
		case 'S':
			putn(o, tm->tm_sec, 2, '0');
			break;
		case 's': {
			struct tm copy = *tm;
			putn(o, (long)mktime(&copy), 1, '0');
			break;
		}
		case 't':
			put(o, "\t");
			break;
		case 'T':
			putn(o, tm->tm_hour, 2, '0');
			put(o, ":");
			putn(o, tm->tm_min, 2, '0');
			put(o, ":");
			putn(o, tm->tm_sec, 2, '0');
			break;
		case 'u': {
			int w = tm->tm_wday == 0 ? 7 : tm->tm_wday;
			putn(o, w, 1, '0');
			break;
		}
		case 'U':
			putn(o, (day_of_year(tm) + 7 - tm->tm_wday) / 7, 2, '0');
			break;
		case 'V': {
			int iso;
			putn(o, iso_week(tm, &iso), 2, '0');
			break;
		}
		case 'w':
			putn(o, tm->tm_wday, 1, '0');
			break;
		case 'W': {
			int wday = tm->tm_wday == 0 ? 6 : tm->tm_wday - 1;
			putn(o, (day_of_year(tm) + 7 - wday) / 7, 2, '0');
			break;
		}
		case 'x':
			if (depth < 3 && t->d_fmt[0] != '\0')
				fmt_out(o, t->d_fmt, tm, t, depth + 1);
			else {
				putn(o, tm->tm_mon + 1, 2, '0');
				put(o, "/");
				putn(o, tm->tm_mday, 2, '0');
				put(o, "/");
				putn(o, (tm->tm_year + 1900) % 100, 2, '0');
			}
			break;
		case 'X':
			if (depth < 3 && t->t_fmt[0] != '\0')
				fmt_out(o, t->t_fmt, tm, t, depth + 1);
			else {
				putn(o, tm->tm_hour, 2, '0');
				put(o, ":");
				putn(o, tm->tm_min, 2, '0');
				put(o, ":");
				putn(o, tm->tm_sec, 2, '0');
			}
			break;
		case 'y':
			putn(o, ((tm->tm_year % 100) + 100) % 100, 2, '0');
			break;
		case 'Y':
			putn(o, tm->tm_year + 1900, 4, '0');
			break;
		case 'z': {
			long off = tm->tm_gmtoff;
			char sign = off < 0 ? '-' : '+';
			if (off < 0)
				off = -off;
			put(o, (char[]){sign, 0});
			putn(o, off / 3600, 2, '0');
			putn(o, (off % 3600) / 60, 2, '0');
			break;
		}
		case 'Z':
			put(o, tm->tm_zone ? tm->tm_zone : "");
			break;
		case '%':
			put(o, "%");
			break;
		case '\0':
			p--;
			break;
		default:
			put(o, (char[]){'%', *p, 0});
			break;
		}
	}
}

size_t __forma_strftime(char *dst, size_t cap, const char *fmt,
    const struct tm *tm, const struct __forma_time_data *t) {
	struct out o = {dst, cap, 0, 0};
	fmt_out(&o, fmt, tm, t, 0);
	if (cap != 0)
		dst[o.len < cap - 1 ? o.len : cap - 1] = 0;
	return (o.overflow || o.len >= cap) && cap != 0 ? 0 : o.len;
}

size_t strftime(char *__restrict dst, size_t cap, const char *__restrict fmt,
    const struct tm *__restrict tm) {
	return __forma_strftime(dst, cap, fmt, tm, __forma_time_now());
}

static int utf8_encode(uint32_t cp, char *out) {
	if (cp < 0x80) {
		out[0] = (char)cp;
		return 1;
	}
	if (cp < 0x800) {
		out[0] = (char)(0xC0 | (cp >> 6));
		out[1] = (char)(0x80 | (cp & 0x3F));
		return 2;
	}
	if (cp < 0x10000) {
		out[0] = (char)(0xE0 | (cp >> 12));
		out[1] = (char)(0x80 | ((cp >> 6) & 0x3F));
		out[2] = (char)(0x80 | (cp & 0x3F));
		return 3;
	}
	out[0] = (char)(0xF0 | (cp >> 18));
	out[1] = (char)(0x80 | ((cp >> 12) & 0x3F));
	out[2] = (char)(0x80 | ((cp >> 6) & 0x3F));
	out[3] = (char)(0x80 | (cp & 0x3F));
	return 4;
}

static int utf8_decode(const char *s, uint32_t *cp) {
	unsigned char c = (unsigned char)s[0];
	if (c < 0x80) {
		*cp = c;
		return 1;
	}
	int n = 0;
	uint32_t v = 0;
	if ((c & 0xE0) == 0xC0) {
		n = 1;
		v = c & 0x1F;
	} else if ((c & 0xF0) == 0xE0) {
		n = 2;
		v = c & 0x0F;
	} else if ((c & 0xF8) == 0xF0) {
		n = 3;
		v = c & 0x07;
	} else {
		*cp = 0xFFFD;
		return 1;
	}
	for (int i = 1; i <= n; i++) {
		if (((unsigned char)s[i] & 0xC0) != 0x80) {
			*cp = 0xFFFD;
			return 1;
		}
		v = (v << 6) | ((unsigned char)s[i] & 0x3F);
	}
	*cp = v;
	return n + 1;
}

size_t wcsftime(wchar_t *__restrict dst, size_t cap,
    const wchar_t *__restrict fmt, const struct tm *__restrict tm) {
	/* 宽格式串先按 UTF-8 编码成窄串（字面量可能是 年/月 等），
	 * strftime 输出后再解码回宽字符。 */
	size_t flen = 0;
	while (fmt[flen])
		flen++;
	char *narrow = malloc(flen * 4 + 1);
	if (narrow == 0)
		return 0;
	size_t pos = 0;
	for (size_t i = 0; i < flen; i++)
		pos += (size_t)utf8_encode((uint32_t)fmt[i], narrow + pos);
	narrow[pos] = 0;

	size_t tmpcap = cap * 4 + 64;
	char *tmp = malloc(tmpcap);
	if (tmp == 0) {
		free(narrow);
		return 0;
	}
	size_t n = strftime(tmp, tmpcap, narrow, tm);
	free(narrow);
	if (n == 0) {
		free(tmp);
		return 0;
	}
	size_t out = 0, i = 0;
	while (i < n) {
		uint32_t cp;
		int used = utf8_decode(tmp + i, &cp);
		if (out + 1 >= cap) {
			free(tmp);
			return 0;
		}
		dst[out++] = (wchar_t)cp;
		i += (size_t)used;
	}
	dst[out] = 0;
	free(tmp);
	return out;
}

int timespec_get(struct timespec *ts, int base) {
	if (base == TIME_UTC)
		return clock_gettime(CLOCK_REALTIME, ts) == 0 ? base : 0;
	return 0;
}

/* ---------------- <sys/time.h> ---------------- */

int gettimeofday(struct timeval *__restrict tv, void *__restrict tz) {
	(void)tz;
	struct timespec ts;
	if (clock_gettime(CLOCK_REALTIME, &ts) != 0)
		return -1;
	if (tv != 0) {
		tv->tv_sec = ts.tv_sec;
		tv->tv_usec = ts.tv_nsec / 1000;
	}
	return 0;
}

#define FORMA_AT_FDCWD (-100)
#define FORMA_AT_SYMLINK_NOFOLLOW 0x100
#define FORMA_AT_EMPTY_PATH 0x1000

static void timeval_to_timespec(const struct timeval *in, struct timespec *out) {
	out[0].tv_sec = in[0].tv_sec;
	out[0].tv_nsec = (long)in[0].tv_usec * 1000;
	out[1].tv_sec = in[1].tv_sec;
	out[1].tv_nsec = (long)in[1].tv_usec * 1000;
}

int futimes(int fd, const struct timeval tv[2]) {
	if (tv == 0)
		return utimensat(fd, "", 0, FORMA_AT_EMPTY_PATH);
	struct timespec ts[2];
	timeval_to_timespec(tv, ts);
	return utimensat(fd, "", ts, FORMA_AT_EMPTY_PATH);
}

/* ---------------- strptime（C locale） ---------------- */

static int parse_uint(const char **pp, int maxdigits, int *out) {
	const char *p = *pp;
	int v = 0, n = 0;
	while (n < maxdigits && *p >= '0' && *p <= '9') {
		v = v * 10 + (*p - '0');
		p++;
		n++;
	}
	if (n == 0)
		return 0;
	*pp = p;
	*out = v;
	return 1;
}

static int parse_name_flat(const char **pp, const char *base, size_t elem,
    int count, int *index) {
	const char *p = *pp;
	for (int i = 0; i < count; i++) {
		const char *n = base + (size_t)i * elem;
		const char *q = p;
		while (*n && *q) {
			int a = (unsigned char)*q;
			int b = (unsigned char)*n;
			if (a >= 'A' && a <= 'Z')
				a += 32;
			if (b >= 'A' && b <= 'Z')
				b += 32;
			if (a != b)
				break;
			q++;
			n++;
		}
		if (*n == '\0') {
			*pp = q;
			*index = i;
			return 1;
		}
	}
	return 0;
}

static char *strptime_impl(const char *s, const char *fmt, struct tm *tm,
    int depth) {
	const struct __forma_time_data *t = __forma_time_now();
	const char *p = s;
	int year_set = 0, century = -1;

	for (const char *f = fmt; *f; f++) {
		if (*f == ' ' || *f == '\t') {
			while (*p == ' ' || *p == '\t')
				p++;
			continue;
		}
		if (*f != '%') {
			if (*p != *f)
				return NULL;
			p++;
			continue;
		}
		f++;
		if (*f == 'E' || *f == 'O')
			f++;
		int v = 0, idx = 0;
		switch (*f) {
		case 'a':
		case 'A': {
			if (!parse_name_flat(&p, &t->day[0][0], FORMA_LOC_TEXT, 7,
			        &idx) &&
			    !parse_name_flat(&p, &t->abday[0][0], FORMA_LOC_SHORT, 7,
			        &idx))
				return NULL;
			tm->tm_wday = idx;
			break;
		}
		case 'b':
		case 'B':
		case 'h': {
			if (!parse_name_flat(&p, &t->mon[0][0], FORMA_LOC_TEXT, 12,
			        &idx) &&
			    !parse_name_flat(&p, &t->abmon[0][0], FORMA_LOC_SHORT, 12,
			        &idx))
				return NULL;
			tm->tm_mon = idx;
			break;
		}
		case 'C':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			century = v;
			break;
		case 'd':
		case 'e':
			while (*p == ' ')
				p++;
			if (!parse_uint(&p, 2, &v))
				return NULL;
			tm->tm_mday = v;
			break;
		case 'H':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			tm->tm_hour = v;
			break;
		case 'I':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			if (v < 1 || v > 12)
				return NULL;
			tm->tm_hour = v % 12;
			break;
		case 'j':
			if (!parse_uint(&p, 3, &v))
				return NULL;
			tm->tm_yday = v - 1;
			break;
		case 'm':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			tm->tm_mon = v - 1;
			break;
		case 'M':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			tm->tm_min = v;
			break;
		case 'n':
		case 't':
			while (*p == ' ' || *p == '\t' || *p == '\n')
				p++;
			break;
		case 'p':
			if (parse_name_flat(&p, &t->pm[0], sizeof(t->pm), 1, &idx)) {
				if (tm->tm_hour < 12)
					tm->tm_hour += 12;
			} else if (parse_name_flat(&p, &t->am[0], sizeof(t->am), 1,
			               &idx)) {
				if (tm->tm_hour == 12)
					tm->tm_hour = 0;
			} else {
				return NULL;
			}
			break;
		case 'S':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			tm->tm_sec = v;
			break;
		case 'y':
			if (!parse_uint(&p, 2, &v))
				return NULL;
			tm->tm_year = v < 69 ? v + 100 : v;
			year_set = 1;
			break;
		case 'Y':
			if (!parse_uint(&p, 4, &v))
				return NULL;
			tm->tm_year = v - 1900;
			year_set = 1;
			break;
		case 'z': {
			int sign = 1;
			if (*p == '+' || *p == '-') {
				sign = (*p == '-') ? -1 : 1;
				p++;
			}
			int hh = 0, mm = 0;
			if (!parse_uint(&p, 2, &hh))
				return NULL;
			if (*p == ':')
				p++;
			if (!parse_uint(&p, 2, &mm))
				return NULL;
			tm->tm_gmtoff = sign * (hh * 3600 + mm * 60);
			break;
		}
		case 'Z': {
			const char *start = p;
			while ((*p >= 'A' && *p <= 'Z') || (*p >= 'a' && *p <= 'z'))
				p++;
			if (p == start)
				return NULL;
			break;
		}
		case 'D': {
			int mon, day, yy;
			if (!parse_uint(&p, 2, &mon))
				return NULL;
			if (*p != '/')
				return NULL;
			p++;
			if (!parse_uint(&p, 2, &day))
				return NULL;
			if (*p != '/')
				return NULL;
			p++;
			if (!parse_uint(&p, 2, &yy))
				return NULL;
			tm->tm_mon = mon - 1;
			tm->tm_mday = day;
			tm->tm_year = yy < 69 ? yy + 100 : yy;
			year_set = 1;
			break;
		}
		case 'x':
			if (depth < 3 && t->d_fmt[0] != '\0') {
				char *next = strptime_impl(p, t->d_fmt, tm, depth + 1);
				if (next == NULL || next == p)
					return NULL;
				p = next;
				year_set = 1;
			} else {
				int mon, day, yy;
				if (!parse_uint(&p, 2, &mon) || *p != '/')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &day) || *p != '/')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &yy))
					return NULL;
				tm->tm_mon = mon - 1;
				tm->tm_mday = day;
				tm->tm_year = yy < 69 ? yy + 100 : yy;
				year_set = 1;
			}
			break;
		case 'F': {
			int y, mon, day;
			if (!parse_uint(&p, 4, &y))
				return NULL;
			if (*p != '-')
				return NULL;
			p++;
			if (!parse_uint(&p, 2, &mon))
				return NULL;
			if (*p != '-')
				return NULL;
			p++;
			if (!parse_uint(&p, 2, &day))
				return NULL;
			tm->tm_year = y - 1900;
			tm->tm_mon = mon - 1;
			tm->tm_mday = day;
			year_set = 1;
			break;
		}
		case 'R':
		case 'T': {
			int h, m, sec = 0;
			if (!parse_uint(&p, 2, &h))
				return NULL;
			if (*p != ':')
				return NULL;
			p++;
			if (!parse_uint(&p, 2, &m))
				return NULL;
			if (*f != 'R') {
				if (*p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &sec))
					return NULL;
			}
			tm->tm_hour = h;
			tm->tm_min = m;
			tm->tm_sec = sec;
			break;
		}
		case 'X':
			if (depth < 3 && t->t_fmt[0] != '\0') {
				char *next = strptime_impl(p, t->t_fmt, tm, depth + 1);
				if (next == NULL || next == p)
					return NULL;
				p = next;
			} else {
				int h, m, sec = 0;
				if (!parse_uint(&p, 2, &h) || *p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &m))
					return NULL;
				if (*p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &sec))
					return NULL;
				tm->tm_hour = h;
				tm->tm_min = m;
				tm->tm_sec = sec;
			}
			break;
		case 'r':
			if (depth < 3 && t->t_fmt_ampm[0] != '\0') {
				char *next = strptime_impl(p, t->t_fmt_ampm, tm,
				    depth + 1);
				if (next == NULL || next == p)
					return NULL;
				p = next;
			} else {
				int h, m, sec;
				if (!parse_uint(&p, 2, &h) || *p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &m) || *p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &sec))
					return NULL;
				if (*p == ' ')
					p++;
				if (parse_name_flat(&p, &t->pm[0], sizeof(t->pm), 1,
				        &idx)) {
					if (h < 12)
						h += 12;
				} else if (parse_name_flat(&p, &t->am[0],
				               sizeof(t->am), 1, &idx)) {
					if (h == 12)
						h = 0;
				} else {
					return NULL;
				}
				tm->tm_hour = h;
				tm->tm_min = m;
				tm->tm_sec = sec;
			}
			break;
		case 'c':
			if (depth < 3 && t->d_t_fmt[0] != '\0') {
				char *next = strptime_impl(p, t->d_t_fmt, tm, depth + 1);
				if (next == NULL || next == p)
					return NULL;
				p = next;
				year_set = 1;
			} else {
				int wd, mon, day, h, m, sec, y;
				if (!parse_name_flat(&p, &t->abday[0][0],
				        FORMA_LOC_SHORT, 7, &wd))
					return NULL;
				while (*p == ' ')
					p++;
				if (!parse_name_flat(&p, &t->abmon[0][0],
				        FORMA_LOC_SHORT, 12, &mon))
					return NULL;
				while (*p == ' ')
					p++;
				if (!parse_uint(&p, 2, &day) || *p != ' ')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &h) || *p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &m) || *p != ':')
					return NULL;
				p++;
				if (!parse_uint(&p, 2, &sec) || *p != ' ')
					return NULL;
				p++;
				if (!parse_uint(&p, 4, &y))
					return NULL;
				tm->tm_wday = wd;
				tm->tm_mon = mon;
				tm->tm_mday = day;
				tm->tm_hour = h;
				tm->tm_min = m;
				tm->tm_sec = sec;
				tm->tm_year = y - 1900;
				year_set = 1;
			}
			break;
		case '%':
			if (*p != '%')
				return NULL;
			p++;
			break;
		case '\0':
			return (char *)p;
		default:
			return NULL;
		}
	}

	if (century >= 0 && year_set)
		tm->tm_year = century * 100 + (tm->tm_year % 100) - 1900;
	return (char *)p;
}

char *strptime(const char *__restrict s, const char *__restrict fmt,
    struct tm *__restrict tm) {
	return strptime_impl(s, fmt, tm, 0);
}
