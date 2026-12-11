/* FormaOS C 运行时：wctype/宽度分类 + FreeBSD collate 兼容桩。
 *
 * 真正的 locale 状态/数据在 forma_locale_data.c，UCA 排序在
 * forma_collate.c。这里的 `__collate_*` 只满足 FreeBSD regex/glob 的
 * 编译期接口：`__collate_load_error` 恒为 1，让第三方走
 * 字节/码位比较的退化路径（我们自己的 strcoll 不依赖它）。
 */
#include <stddef.h>
#include <limits.h>
#include <wchar.h>
#include <wctype.h>

#include "collate.h"
#include <langinfo.h>
#include <locale.h>

/* 终端显示宽度等宽字符分类见下；locale 数据/排序/时间在
 * forma_locale_data.c / forma_collate.c / forma_time.c。 */
#include <stddef.h>
#include <limits.h>
#include <wchar.h>
#include <wctype.h>

#include "collate.h"
#include <langinfo.h>
#include <locale.h>

/* C locale 的 rune 表（仅 __encoding 会被 strcmp 看到）。
 * 标成 "UTF-8"：glob/regcomp 在 MB_CUR_MAX > 1 时用它决定能否做字节子串
 * 优化；C locale 下 MB_CUR_MAX == 1，这个字段不会被读取。 */
struct _RuneLocale forma_c_rune_locale = {.__encoding = "UTF-8", .__mb_cur_max = 4};

size_t __collate_collating_symbol(wchar_t *buf, size_t n, const char *s,
    size_t len, mbstate_t *ps) {
	(void)buf, (void)n, (void)s, (void)len, (void)ps;
	return 0;
}

int __collate_equiv_class(const char *name, size_t len, mbstate_t *ps) {
	(void)name, (void)len, (void)ps;
	return 0; /* no equivalence classes in C locale */
}

int __collate_equiv_value(void *loc, const wchar_t *str, size_t len) {
	(void)loc, (void)str, (void)len;
	return 0;
}

size_t __collate_equiv_match(int ec, wchar_t *buf, size_t n, wchar_t start,
    const char *s, size_t len, mbstate_t *ps, size_t *matchlen) {
	(void)ec, (void)buf, (void)n, (void)start, (void)s, (void)len, (void)ps;
	if (matchlen != NULL)
		*matchlen = 0;
	return 0;
}

int __collate_load_tables(const char *encoding) {
	(void)encoding;
	return -1;
}

int __collate_range_cmp(char c1, char c2) {
	return (int)(unsigned char)c1 - (int)(unsigned char)c2;
}

int __wcollate_range_cmp(wchar_t c1, wchar_t c2) {
	wchar_t a = c1, b = c2;
	return a < b ? -1 : (a > b ? 1 : 0);
}

size_t _collate_wxfrm(struct xlocale_collate *table, const wchar_t *src,
    wchar_t *dst, size_t len) {
	(void)table, (void)src, (void)dst, (void)len;
	return 0;
}

size_t _collate_sxfrm(struct xlocale_collate *table, const wchar_t *src,
    char *dst, size_t len) {
	(void)table, (void)src, (void)dst, (void)len;
	return 0;
}

void _collate_lookup(struct xlocale_collate *table, const wchar_t *t, int *n,
    int *off, int which, const int **pp) {
	(void)table, (void)t, (void)n, (void)off, (void)which;
	if (pp != NULL)
		*pp = NULL;
}

/* ---------------- wctype：类名 → 句柄，ASCII 判定 ---------------- */

enum {
	WCT_ALNUM = 1,
	WCT_ALPHA,
	WCT_BLANK,
	WCT_CNTRL,
	WCT_DIGIT,
	WCT_GRAPH,
	WCT_LOWER,
	WCT_PRINT,
	WCT_PUNCT,
	WCT_SPACE,
	WCT_UPPER,
	WCT_XDIGIT,
};

static const struct {
	const char *name;
	int kind;
} wctype_names[] = {
    {"alnum", WCT_ALNUM}, {"alpha", WCT_ALPHA}, {"blank", WCT_BLANK},
    {"cntrl", WCT_CNTRL}, {"digit", WCT_DIGIT}, {"graph", WCT_GRAPH},
    {"lower", WCT_LOWER}, {"print", WCT_PRINT}, {"punct", WCT_PUNCT},
    {"space", WCT_SPACE}, {"upper", WCT_UPPER}, {"xdigit", WCT_XDIGIT},
};

static int ascii_is(int kind, unsigned int c) {
	if (c > 0x7f)
		return 0;
	switch (kind) {
	case WCT_ALNUM:
		return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') ||
		       (c >= 'A' && c <= 'Z');
	case WCT_ALPHA:
		return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
	case WCT_BLANK:
		return c == ' ' || c == '\t';
	case WCT_CNTRL:
		return c < 0x20 || c == 0x7f;
	case WCT_DIGIT:
		return c >= '0' && c <= '9';
	case WCT_GRAPH:
		return c > 0x20 && c < 0x7f;
	case WCT_LOWER:
		return c >= 'a' && c <= 'z';
	case WCT_PRINT:
		return c >= 0x20 && c < 0x7f;
	case WCT_PUNCT:
		return c > 0x20 && c < 0x7f && ascii_is(WCT_GRAPH, c) &&
		       !ascii_is(WCT_ALNUM, c);
	case WCT_SPACE:
		return c == ' ' || (c >= '\t' && c <= '\r');
	case WCT_UPPER:
		return c >= 'A' && c <= 'Z';
	case WCT_XDIGIT:
		return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') ||
		       (c >= 'A' && c <= 'F');
	default:
		return 0;
	}
}

/* Unicode 分类/大小写表（tools/gen_unicode_tables.py 生成）。 */
#include "forma_unicode_tables.h"

static int u_in_ranges(const struct u_range *r, unsigned n, uint32_t c) {
	unsigned lo = 0, hi = n;
	while (lo < hi) {
		unsigned mid = (lo + hi) / 2;
		if (c < r[mid].lo)
			hi = mid;
		else if (c > r[mid].hi)
			lo = mid + 1;
		else
			return 1;
	}
	return 0;
}

static uint32_t u_case_lookup(const struct u_case *t, unsigned n, uint32_t c) {
	unsigned lo = 0, hi = n;
	while (lo < hi) {
		unsigned mid = (lo + hi) / 2;
		if (c < t[mid].from)
			hi = mid;
		else if (c > t[mid].from)
			lo = mid + 1;
		else
			return t[mid].to;
	}
	return c;
}

static int u_classify(int kind, unsigned int c, int utf8) {
	if (!utf8)
		return ascii_is(kind, c);
	switch (kind) {
	case WCT_ALNUM:
		return u_in_ranges(u_alnum, u_alnum_count, c);
	case WCT_ALPHA:
		return u_in_ranges(u_alpha, u_alpha_count, c);
	case WCT_BLANK:
		return u_in_ranges(u_blank, u_blank_count, c);
	case WCT_CNTRL:
		return u_in_ranges(u_cntrl, u_cntrl_count, c);
	case WCT_DIGIT:
		return u_in_ranges(u_digit, u_digit_count, c);
	case WCT_GRAPH:
		return u_in_ranges(u_graph, u_graph_count, c);
	case WCT_LOWER:
		return u_in_ranges(u_lower, u_lower_count, c);
	case WCT_PRINT:
		return u_in_ranges(u_print, u_print_count, c);
	case WCT_PUNCT:
		return u_in_ranges(u_punct, u_punct_count, c);
	case WCT_SPACE:
		return u_in_ranges(u_space, u_space_count, c);
	case WCT_UPPER:
		return u_in_ranges(u_upper, u_upper_count, c);
	case WCT_XDIGIT:
		return c < 0x80 && ascii_is(WCT_XDIGIT, c);
	default:
		return 0;
	}
}

wctype_t wctype(const char *name) {
	if (name == NULL)
		return 0;
	for (size_t i = 0; i < sizeof(wctype_names) / sizeof(wctype_names[0]); i++) {
		const char *a = name;
		const char *b = wctype_names[i].name;
		while (*a != '\0' && *a == *b) {
			a++;
			b++;
		}
		if (*a == '\0' && *b == '\0')
			return (wctype_t)wctype_names[i].kind;
	}
	return 0;
}

int iswctype(wint_t wc, wctype_t desc) {
	return u_classify((int)desc, (unsigned int)wc, __forma_locale_is_utf8());
}

int iswalpha(wint_t c) { return u_classify(WCT_ALPHA, c, __forma_locale_is_utf8()); }
int iswdigit(wint_t c) { return u_classify(WCT_DIGIT, c, __forma_locale_is_utf8()); }
int iswalnum(wint_t c) { return u_classify(WCT_ALNUM, c, __forma_locale_is_utf8()); }
int iswspace(wint_t c) { return u_classify(WCT_SPACE, c, __forma_locale_is_utf8()); }
int iswupper(wint_t c) { return u_classify(WCT_UPPER, c, __forma_locale_is_utf8()); }
int iswlower(wint_t c) { return u_classify(WCT_LOWER, c, __forma_locale_is_utf8()); }
int iswprint(wint_t c) { return u_classify(WCT_PRINT, c, __forma_locale_is_utf8()); }
int iswpunct(wint_t c) { return u_classify(WCT_PUNCT, c, __forma_locale_is_utf8()); }
int iswcntrl(wint_t c) { return u_classify(WCT_CNTRL, c, __forma_locale_is_utf8()); }
int iswxdigit(wint_t c) { return u_classify(WCT_XDIGIT, c, __forma_locale_is_utf8()); }
int iswblank(wint_t c) { return u_classify(WCT_BLANK, c, __forma_locale_is_utf8()); }
int iswgraph(wint_t c) { return u_classify(WCT_GRAPH, c, __forma_locale_is_utf8()); }

wint_t towlower(wint_t c) {
	if (!__forma_locale_is_utf8())
		return (c >= 'A' && c <= 'Z') ? (wint_t)(c - 'A' + 'a') : c;
	return (wint_t)u_case_lookup(u_tolower, u_tolower_count, (uint32_t)c);
}

wint_t towupper(wint_t c) {
	if (!__forma_locale_is_utf8())
		return (c >= 'a' && c <= 'z') ? (wint_t)(c - 'a' + 'A') : c;
	return (wint_t)u_case_lookup(u_toupper, u_toupper_count, (uint32_t)c);
}

/* ---------------- 终端显示宽度 ---------------- */

int wcwidth(wchar_t c) {
	if (c == 0)
		return 0;
	if (!__forma_locale_is_utf8()) {
		if (c >= 0x20 && c < 0x7f)
			return 1;
		return -1;
	}
	if (!iswprint(c))
		return -1;
	if (u_in_ranges(u_width_zero, u_width_zero_count, (uint32_t)c))
		return 0;
	if (u_in_ranges(u_width_wide, u_width_wide_count, (uint32_t)c))
		return 2;
	return 1;
}

int wcswidth(const wchar_t *s, size_t n) {
	int total = 0;
	for (size_t i = 0; i < n && s[i]; i++) {
		int w = wcwidth(s[i]);
		if (w < 0)
			return -1;
		total += w;
	}
	return total;
}

wctrans_t wctrans(const char *name) {
	(void)name;
	return 0;
}

wint_t towctrans(wint_t c, wctrans_t desc) {
	(void)desc;
	return c;
}

/* 没有 setuid 语义的过渡期：secure_getenv 就是 getenv。 */
char *getenv(const char *);
char *secure_getenv(const char *name) {
	return getenv(name);
}

/* 目前没有 utmp/login 记录来源：返回 NULL（glob 的 ~ 展开会退化为 HOME）。 */
char *getlogin(void) {
	return NULL;
}
