/* forma_locale_data.c —— POSIX locale 状态、locale 数据加载与分类查询。
 *
 * 数据来源：镜像的 /System/share/locale/<name>/LC_* 文本文件（由
 * tools/gen_locale_data.js 生成；LE_CTYPE 同时作为“该 locale 是否存在”
 * 的探测文件）。C 与 C.UTF-8 编译进运行时，不依赖镜像。
 *
 * 语义要点：
 *   - setlocale(cat, "") 按 LC_ALL → LC_<cat> → LANG → "C" 解析；
 *   - 不支持的 locale 名返回 NULL 且不改变当前状态（POSIX）；
 *   - LC_ALL 支持混合分类（"LC_TIME=de_DE.UTF-8;LC_NUMERIC=fr_FR.UTF-8"），
 *     setlocale(LC_ALL, NULL) 在分类不同时返回同样的复合串；
 *   - 线程模型：与 glibc 的全局 locale 一样是进程级状态；newlocale/uselocale
 *     的句柄不可变，可安全共享。
 */
#include <fcntl.h>
#include <langinfo.h>
#include <locale.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wchar.h>

#include "collate.h"
#include "forma_locale_priv.h"

/* ---------------- C / C.UTF-8 内置数据 ---------------- */

#define C_MONETARY_FIELDS \
	.int_curr_symbol = "", .currency_symbol = "", \
	.mon_decimal_point = "", .mon_thousands_sep = "", .mon_grouping = "", \
	.positive_sign = "", .negative_sign = "", \
	.int_frac_digits = 127, .frac_digits = 127, \
	.p_cs_precedes = 127, .p_sep_by_space = 127, \
	.n_cs_precedes = 127, .n_sep_by_space = 127, \
	.p_sign_posn = 127, .n_sign_posn = 127

static struct __forma_locale_impl c_impl = {
    .name = "C",
    .codeset = "US-ASCII",
    .collate_c = 1,
    .utf8 = 0,
    .loaded = 1,
    .tailor = NULL,
    .time = {
        .day = {"Sunday", "Monday", "Tuesday", "Wednesday", "Thursday",
            "Friday", "Saturday"},
        .abday = {"Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"},
        .mon = {"January", "February", "March", "April", "May", "June",
            "July", "August", "September", "October", "November", "December"},
        .abmon = {"Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug",
            "Sep", "Oct", "Nov", "Dec"},
        .d_t_fmt = "%a %b %e %H:%M:%S %Y",
        .d_fmt = "%m/%d/%y",
        .t_fmt = "%H:%M:%S",
        .t_fmt_ampm = "%I:%M:%S %p",
        .am = "AM",
        .pm = "PM",
        .date_fmt = "%a %b %e %H:%M:%S %Z %Y",
        .yesexpr = "^[yY]",
        .noexpr = "^[nN]",
    },
    .num = {.decimal_point = ".", .thousands_sep = "", .grouping = ""},
    .mon = {C_MONETARY_FIELDS},
};

static struct xlocale_collate forma_collate_c = {.__collate_load_error = 1};

static struct __forma_locale c_obj;
static struct __forma_locale utf8_obj;
static struct __forma_locale_impl utf8_impl;

static struct __forma_locale_impl pool_impl[FORMA_LOC_POOL];
static struct __forma_locale pool_obj[FORMA_LOC_POOL];
static int pool_used;
static int initialized;

static struct __forma_locale *cur[6];

static const char *const cat_env[6] = {"LC_CTYPE", "LC_NUMERIC", "LC_TIME",
    "LC_COLLATE", "LC_MONETARY", "LC_MESSAGES"};
static const char *const cat_name[6] = {"LC_CTYPE", "LC_NUMERIC", "LC_TIME",
    "LC_COLLATE", "LC_MONETARY", "LC_MESSAGES"};

static void ensure_init(void) {
	if (initialized)
		return;
	initialized = 1;

	utf8_impl = c_impl;
	strcpy(utf8_impl.name, "C.UTF-8");
	strcpy(utf8_impl.codeset, "UTF-8");
	utf8_impl.utf8 = 1;

	memset(&c_obj, 0, sizeof(c_obj));
	c_obj.components[XLC_COLLATE] = &forma_collate_c;
	c_obj.utf8 = 0;
	c_obj.impl = &c_impl;

	memset(&utf8_obj, 0, sizeof(utf8_obj));
	utf8_obj.components[XLC_COLLATE] = &forma_collate_c;
	utf8_obj.utf8 = 1;
	utf8_obj.impl = &utf8_impl;

	for (int i = 0; i < 6; i++)
		cur[i] = &c_obj;
}

struct __forma_locale *__forma_cur(int category) {
	ensure_init();
	if (category < 0 || category > 5)
		return cur[0];
	return cur[category];
}

/* ---------------- 小工具 ---------------- */

static char *trim(char *s) {
	while (*s == ' ' || *s == '\t')
		s++;
	char *end = s + strlen(s);
	while (end > s && (end[-1] == ' ' || end[-1] == '\t' || end[-1] == '\r' ||
	                      end[-1] == '\n'))
		*--end = '\0';
	return s;
}

static void copy_str(char *dst, size_t cap, const char *src) {
	size_t n = strlen(src);
	if (n >= cap)
		n = cap - 1;
	memcpy(dst, src, n);
	dst[n] = '\0';
}

static int ci_equal(const char *a, const char *b) {
	for (;; a++, b++) {
		unsigned ca = (unsigned char)*a, cb = (unsigned char)*b;
		if (ca >= 'A' && ca <= 'Z')
			ca += 'a' - 'A';
		if (cb >= 'A' && cb <= 'Z')
			cb += 'a' - 'A';
		if (ca != cb)
			return 0;
		if (ca == 0)
			return 1;
	}
}

static void split_list(char *v, char *base, size_t elem, int count) {
	int index = 0;
	char *p = v;
	while (index < count && p != NULL) {
		char *sep = strchr(p, '|');
		if (sep != NULL)
			*sep = '\0';
		copy_str(base + (size_t)index * elem, elem, p);
		index++;
		p = sep != NULL ? sep + 1 : NULL;
	}
}

static void parse_grouping(const char *v, char *out, size_t cap) {
	size_t n = 0;
	while (*v != '\0' && n + 1 < cap) {
		while (*v == ',' || *v == ' ')
			v++;
		if (*v == '\0')
			break;
		int x = 0;
		while (*v >= '0' && *v <= '9') {
			x = x * 10 + (*v - '0');
			v++;
		}
		out[n++] = (char)x;
	}
	out[n] = '\0';
}

static int read_locale_file(const char *name, const char *file, char *buf,
    size_t cap) {
	static const char prefix[] = "/System/share/locale/";
	size_t pos = 0;
	for (size_t i = 0; i + 1 < sizeof(prefix); i++)
		buf[pos++] = prefix[i];
	for (const char *p = name; *p != '\0' && pos + 1 < cap; p++)
		buf[pos++] = *p;
	if (pos + 1 < cap)
		buf[pos++] = '/';
	for (const char *p = file; *p != '\0' && pos + 1 < cap; p++)
		buf[pos++] = *p;
	if (pos >= cap)
		return 0;
	buf[pos] = '\0';

	int fd = open(buf, O_RDONLY);
	if (fd < 0)
		return 0;
	size_t n = 0;
	while (n + 1 < cap) {
		ssize_t r = read(fd, buf + n, cap - 1 - n);
		if (r <= 0)
			break;
		n += (size_t)r;
	}
	close(fd);
	buf[n] = '\0';
	return 1;
}

/* ---------------- 文件解析 ---------------- */

static void parse_time_file(char *buf, struct __forma_time_data *t) {
	for (char *line = buf; line != NULL && *line != '\0';) {
		char *nl = strchr(line, '\n');
		if (nl != NULL)
			*nl = '\0';
		char *eq = strchr(line, '=');
		if (eq != NULL) {
			*eq = '\0';
			char *key = trim(line);
			char *val = trim(eq + 1);
			if (strcmp(key, "day") == 0)
				split_list(val, &t->day[0][0], FORMA_LOC_TEXT, 7);
			else if (strcmp(key, "abday") == 0)
				split_list(val, &t->abday[0][0], FORMA_LOC_SHORT, 7);
			else if (strcmp(key, "mon") == 0)
				split_list(val, &t->mon[0][0], FORMA_LOC_TEXT, 12);
			else if (strcmp(key, "abmon") == 0)
				split_list(val, &t->abmon[0][0], FORMA_LOC_SHORT, 12);
			else if (strcmp(key, "am") == 0)
				copy_str(t->am, sizeof(t->am), val);
			else if (strcmp(key, "pm") == 0)
				copy_str(t->pm, sizeof(t->pm), val);
			else if (strcmp(key, "d_fmt") == 0)
				copy_str(t->d_fmt, sizeof(t->d_fmt), val);
			else if (strcmp(key, "t_fmt") == 0)
				copy_str(t->t_fmt, sizeof(t->t_fmt), val);
			else if (strcmp(key, "t_fmt_ampm") == 0)
				copy_str(t->t_fmt_ampm, sizeof(t->t_fmt_ampm), val);
			else if (strcmp(key, "d_t_fmt") == 0)
				copy_str(t->d_t_fmt, sizeof(t->d_t_fmt), val);
			else if (strcmp(key, "date_fmt") == 0)
				copy_str(t->date_fmt, sizeof(t->date_fmt), val);
			else if (strcmp(key, "yesexpr") == 0)
				copy_str(t->yesexpr, sizeof(t->yesexpr), val);
			else if (strcmp(key, "noexpr") == 0)
				copy_str(t->noexpr, sizeof(t->noexpr), val);
		}
		line = nl != NULL ? nl + 1 : NULL;
	}
}

static void parse_numeric_file(char *buf, struct __forma_num_data *n) {
	for (char *line = buf; line != NULL && *line != '\0';) {
		char *nl = strchr(line, '\n');
		if (nl != NULL)
			*nl = '\0';
		char *eq = strchr(line, '=');
		if (eq != NULL) {
			*eq = '\0';
			char *key = trim(line);
			char *val = trim(eq + 1);
			if (strcmp(key, "decimal_point") == 0)
				copy_str(n->decimal_point, sizeof(n->decimal_point), val);
			else if (strcmp(key, "thousands_sep") == 0)
				copy_str(n->thousands_sep, sizeof(n->thousands_sep), val);
			else if (strcmp(key, "grouping") == 0)
				parse_grouping(val, n->grouping, sizeof(n->grouping));
		}
		line = nl != NULL ? nl + 1 : NULL;
	}
}

static void parse_monetary_file(char *buf, struct __forma_mon_data *m) {
	for (char *line = buf; line != NULL && *line != '\0';) {
		char *nl = strchr(line, '\n');
		if (nl != NULL)
			*nl = '\0';
		char *eq = strchr(line, '=');
		if (eq != NULL) {
			*eq = '\0';
			char *key = trim(line);
			char *val = trim(eq + 1);
			if (strcmp(key, "int_curr_symbol") == 0)
				copy_str(m->int_curr_symbol, sizeof(m->int_curr_symbol), val);
			else if (strcmp(key, "currency_symbol") == 0)
				copy_str(m->currency_symbol, sizeof(m->currency_symbol), val);
			else if (strcmp(key, "mon_decimal_point") == 0)
				copy_str(m->mon_decimal_point,
				    sizeof(m->mon_decimal_point), val);
			else if (strcmp(key, "mon_thousands_sep") == 0)
				copy_str(m->mon_thousands_sep,
				    sizeof(m->mon_thousands_sep), val);
			else if (strcmp(key, "mon_grouping") == 0)
				parse_grouping(val, m->mon_grouping,
				    sizeof(m->mon_grouping));
			else if (strcmp(key, "positive_sign") == 0)
				copy_str(m->positive_sign, sizeof(m->positive_sign), val);
			else if (strcmp(key, "negative_sign") == 0)
				copy_str(m->negative_sign, sizeof(m->negative_sign), val);
			else if (strcmp(key, "int_frac_digits") == 0)
				m->int_frac_digits = (signed char)atoi(val);
			else if (strcmp(key, "frac_digits") == 0)
				m->frac_digits = (signed char)atoi(val);
			else if (strcmp(key, "p_cs_precedes") == 0)
				m->p_cs_precedes = (signed char)atoi(val);
			else if (strcmp(key, "p_sep_by_space") == 0)
				m->p_sep_by_space = (signed char)atoi(val);
			else if (strcmp(key, "n_cs_precedes") == 0)
				m->n_cs_precedes = (signed char)atoi(val);
			else if (strcmp(key, "n_sep_by_space") == 0)
				m->n_sep_by_space = (signed char)atoi(val);
			else if (strcmp(key, "p_sign_posn") == 0)
				m->p_sign_posn = (signed char)atoi(val);
			else if (strcmp(key, "n_sign_posn") == 0)
				m->n_sign_posn = (signed char)atoi(val);
		}
		line = nl != NULL ? nl + 1 : NULL;
	}
	size_t len = strlen(m->int_curr_symbol);
	if (len > 0 && len + 2 < sizeof(m->int_curr_symbol) &&
	    m->int_curr_symbol[len - 1] != ' ') {
		m->int_curr_symbol[len] = ' ';
		m->int_curr_symbol[len + 1] = '\0';
	}
}

/* ---------------- locale 名解析与加载 ---------------- */

static int canonicalize(const char *in, char *out) {
	size_t n = strlen(in);
	if (n == 0 || n + 8 >= FORMA_LOC_NAME)
		return 0;
	if (strchr(in, '@') != NULL)
		return 0; /* 修饰符（@latin 等）暂不支持 */
	memcpy(out, in, n + 1);
	char *dot = strrchr(out, '.');
	if (dot != NULL) {
		if (ci_equal(dot + 1, "utf8") || ci_equal(dot + 1, "utf-8")) {
			strcpy(dot, ".UTF-8");
		} else {
			return 0;
		}
	} else {
		strcpy(out + n, ".UTF-8");
	}
	return 1;
}

static struct __forma_locale *locale_from_name(const char *name);

static struct __forma_locale *load_locale(const char *canon) {
	if (pool_used >= FORMA_LOC_POOL)
		return NULL;
	int index = pool_used;
	struct __forma_locale_impl *impl = &pool_impl[index];
	*impl = c_impl;
	copy_str(impl->name, sizeof(impl->name), canon);
	copy_str(impl->codeset, sizeof(impl->codeset), "UTF-8");
	impl->utf8 = 1;
	impl->collate_c = 0;
	impl->loaded = 1;
	impl->tailor = NULL;

	char buf[2048];
	if (!read_locale_file(canon, "LC_CTYPE", buf, sizeof(buf)))
		return NULL; /* 目录不存在 → 该 locale 不支持 */

	for (char *line = buf; line != NULL && *line != '\0';) {
		char *nl = strchr(line, '\n');
		if (nl != NULL)
			*nl = '\0';
		char *eq = strchr(line, '=');
		if (eq != NULL) {
			*eq = '\0';
			char *key = trim(line);
			char *val = trim(eq + 1);
			if (strcmp(key, "codeset") == 0)
				copy_str(impl->codeset, sizeof(impl->codeset), val);
			else if (strcmp(key, "name") == 0)
				copy_str(impl->name, sizeof(impl->name), val);
		}
		line = nl != NULL ? nl + 1 : NULL;
	}
	/* LC_CTYPE 缺失时保持 UTF-8；真实数据都是 UTF-8。 */
	impl->utf8 = ci_equal(impl->codeset, "UTF-8");

	if (read_locale_file(canon, "LC_TIME", buf, sizeof(buf)))
		parse_time_file(buf, &impl->time);
	if (read_locale_file(canon, "LC_NUMERIC", buf, sizeof(buf)))
		parse_numeric_file(buf, &impl->num);
	if (read_locale_file(canon, "LC_MONETARY", buf, sizeof(buf)))
		parse_monetary_file(buf, &impl->mon);
	if (read_locale_file(canon, "LC_COLLATE", buf, sizeof(buf))) {
		for (char *line = buf; line != NULL && *line != '\0';) {
			char *nl = strchr(line, '\n');
			if (nl != NULL)
				*nl = '\0';
			char *eq = strchr(line, '=');
			if (eq != NULL) {
				*eq = '\0';
				if (strcmp(trim(line), "tailoring") == 0) {
					const char *val = trim(eq + 1);
					if (strcmp(val, "root") != 0)
						impl->tailor = __forma_tailor_by_name(val);
				}
			}
			line = nl != NULL ? nl + 1 : NULL;
		}
	}

	struct __forma_locale *obj = &pool_obj[index];
	memset(obj, 0, sizeof(*obj));
	obj->components[XLC_COLLATE] = &forma_collate_c;
	obj->utf8 = impl->utf8;
	obj->impl = impl;
	pool_used++;
	return obj;
}

static struct __forma_locale *locale_from_name(const char *name) {
	ensure_init();
	if (name == NULL)
		return NULL;
	if (strcmp(name, "C") == 0 || strcmp(name, "POSIX") == 0)
		return &c_obj;
	if (strcmp(name, "C.UTF-8") == 0 || strcmp(name, "C.utf8") == 0)
		return &utf8_obj;
	char canon[FORMA_LOC_NAME];
	if (!canonicalize(name, canon))
		return NULL;
	if (strcmp(canon, "C.UTF-8") == 0)
		return &utf8_obj;
	for (int i = 0; i < pool_used; i++) {
		if (strcmp(pool_impl[i].name, canon) == 0)
			return &pool_obj[i];
	}
	return load_locale(canon);
}

/* ---------------- setlocale ---------------- */

static char retbuf[512];

static char *all_string(void) {
	int same = 1;
	for (int i = 1; i < 6; i++) {
		if (cur[i] != cur[0])
			same = 0;
	}
	if (same)
		return (char *)cur[0]->impl->name;
	size_t pos = 0;
	for (int i = 0; i < 6; i++) {
		const char *s = cat_name[i];
		while (*s != '\0' && pos + 1 < sizeof(retbuf))
			retbuf[pos++] = *s++;
		if (pos + 1 < sizeof(retbuf))
			retbuf[pos++] = '=';
		s = cur[i]->impl->name;
		while (*s != '\0' && pos + 1 < sizeof(retbuf))
			retbuf[pos++] = *s++;
		if (i != 5 && pos + 1 < sizeof(retbuf))
			retbuf[pos++] = ';';
	}
	retbuf[pos] = '\0';
	return retbuf;
}

static char *current_string(int category) {
	if (category == LC_ALL)
		return all_string();
	return (char *)cur[category]->impl->name;
}

static int from_env(int category) {
	struct __forma_locale *chosen[6];
	const char *all = getenv("LC_ALL");
	int first = category == LC_ALL ? 0 : category;
	int last = category == LC_ALL ? 5 : category;
	for (int i = first; i <= last; i++) {
		const char *v = all;
		if (v == NULL || *v == '\0')
			v = getenv(cat_env[i]);
		if (v == NULL || *v == '\0')
			v = getenv("LANG");
		if (v == NULL || *v == '\0')
			v = "C";
		chosen[i] = locale_from_name(v);
		if (chosen[i] == NULL)
			return 0;
	}
	for (int i = first; i <= last; i++)
		cur[i] = chosen[i];
	return 1;
}

static int cat_by_name(const char *s, size_t n) {
	for (int i = 0; i < 6; i++) {
		size_t len = strlen(cat_name[i]);
		if (len == n && memcmp(s, cat_name[i], n) == 0)
			return i;
	}
	return -1;
}

static int apply_composite(const char *s) {
	struct __forma_locale *chosen[6];
	int have[6] = {0, 0, 0, 0, 0, 0};
	const char *p = s;
	while (*p != '\0') {
		const char *semi = strchr(p, ';');
		size_t len = semi != NULL ? (size_t)(semi - p) : strlen(p);
		const char *eq = memchr(p, '=', len);
		if (eq == NULL)
			return 0;
		int cat = cat_by_name(p, (size_t)(eq - p));
		if (cat < 0)
			return 0;
		size_t nlen = len - (size_t)(eq + 1 - p);
		if (nlen == 0 || nlen >= FORMA_LOC_NAME)
			return 0;
		char name[FORMA_LOC_NAME];
		memcpy(name, eq + 1, nlen);
		name[nlen] = '\0';
		struct __forma_locale *loc = locale_from_name(trim(name));
		if (loc == NULL)
			return 0;
		chosen[cat] = loc;
		have[cat] = 1;
		p = semi != NULL ? semi + 1 : p + len;
	}
	for (int i = 0; i < 6; i++) {
		if (!have[i])
			return 0;
	}
	for (int i = 0; i < 6; i++)
		cur[i] = chosen[i];
	return 1;
}

char *setlocale(int category, const char *locale) {
	ensure_init();
	if (category < 0 || category > LC_ALL)
		return NULL;
	if (locale == NULL)
		return current_string(category);
	if (locale[0] == '\0')
		return from_env(category) ? current_string(category) : NULL;
	if (category == LC_ALL && strchr(locale, '=') != NULL)
		return apply_composite(locale) ? current_string(LC_ALL) : NULL;
	struct __forma_locale *loc = locale_from_name(locale);
	if (loc == NULL)
		return NULL;
	if (category == LC_ALL) {
		for (int i = 0; i < 6; i++)
			cur[i] = loc;
	} else {
		cur[category] = loc;
	}
	return current_string(category);
}

/* ---------------- localeconv / nl_langinfo ---------------- */

static struct lconv lconv_now;

static struct lconv *build_lconv(const struct __forma_num_data *n,
    const struct __forma_mon_data *m) {
	lconv_now.decimal_point = (char *)n->decimal_point;
	lconv_now.thousands_sep = (char *)n->thousands_sep;
	lconv_now.grouping = (char *)n->grouping;
	lconv_now.int_curr_symbol = (char *)m->int_curr_symbol;
	lconv_now.currency_symbol = (char *)m->currency_symbol;
	lconv_now.mon_decimal_point = (char *)m->mon_decimal_point;
	lconv_now.mon_thousands_sep = (char *)m->mon_thousands_sep;
	lconv_now.mon_grouping = (char *)m->mon_grouping;
	lconv_now.positive_sign = (char *)m->positive_sign;
	lconv_now.negative_sign = (char *)m->negative_sign;
	lconv_now.int_frac_digits = m->int_frac_digits;
	lconv_now.frac_digits = m->frac_digits;
	lconv_now.p_cs_precedes = m->p_cs_precedes;
	lconv_now.p_sep_by_space = m->p_sep_by_space;
	lconv_now.n_cs_precedes = m->n_cs_precedes;
	lconv_now.n_sep_by_space = m->n_sep_by_space;
	lconv_now.p_sign_posn = m->p_sign_posn;
	lconv_now.n_sign_posn = m->n_sign_posn;
	lconv_now.int_p_cs_precedes = m->p_cs_precedes;
	lconv_now.int_p_sep_by_space = m->p_sep_by_space;
	lconv_now.int_n_cs_precedes = m->n_cs_precedes;
	lconv_now.int_n_sep_by_space = m->n_sep_by_space;
	lconv_now.int_p_sign_posn = m->p_sign_posn;
	lconv_now.int_n_sign_posn = m->n_sign_posn;
	return &lconv_now;
}

struct lconv *__forma_lconv_of(locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	if (loc != NULL)
		return build_lconv(&loc->impl->num, &loc->impl->mon);
	return build_lconv(&cur[LC_NUMERIC]->impl->num,
	    &cur[LC_MONETARY]->impl->mon);
}

struct lconv *localeconv(void) { return __forma_lconv_of(NULL); }

const char *__forma_nl_langinfo_of(nl_item item, locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	const struct __forma_time_data *t =
	    loc != NULL ? &loc->impl->time : &cur[LC_TIME]->impl->time;
	const struct __forma_num_data *n =
	    loc != NULL ? &loc->impl->num : &cur[LC_NUMERIC]->impl->num;
	const struct __forma_mon_data *m =
	    loc != NULL ? &loc->impl->mon : &cur[LC_MONETARY]->impl->mon;
	if (item >= DAY_1 && item <= DAY_7)
		return t->day[item - DAY_1];
	if (item >= ABDAY_1 && item <= ABDAY_7)
		return t->abday[item - ABDAY_1];
	if (item >= MON_1 && item <= MON_12)
		return t->mon[item - MON_1];
	if (item >= ABMON_1 && item <= ABMON_12)
		return t->abmon[item - ABMON_1];
	switch (item) {
	case CODESET:
		return loc != NULL ? loc->impl->codeset
		                   : cur[LC_CTYPE]->impl->codeset;
	case D_T_FMT:
		return t->d_t_fmt;
	case D_FMT:
		return t->d_fmt;
	case T_FMT:
		return t->t_fmt;
	case T_FMT_AMPM:
		return t->t_fmt_ampm;
	case AM_STR:
		return t->am;
	case PM_STR:
		return t->pm;
	case DATE_FMT:
		return t->date_fmt;
	case RADIXCHAR:
		return n->decimal_point;
	case THOUSEP:
		return n->thousands_sep;
	case YESEXPR:
		return t->yesexpr;
	case NOEXPR:
		return t->noexpr;
	case CRNCYSTR:
		return m->currency_symbol;
	default:
		return "";
	}
}

char *nl_langinfo(nl_item item) {
	return (char *)__forma_nl_langinfo_of(item, NULL);
}

char *nl_langinfo_l(nl_item item, locale_t loc) {
	return (char *)__forma_nl_langinfo_of(item, loc);
}

/* ---------------- xlocale 句柄 ---------------- */

static void copy_category(struct __forma_locale_impl *dst,
    const struct __forma_locale_impl *src, int cat) {
	switch (cat) {
	case LC_CTYPE:
		dst->utf8 = src->utf8;
		copy_str(dst->codeset, sizeof(dst->codeset), src->codeset);
		break;
	case LC_NUMERIC:
		dst->num = src->num;
		break;
	case LC_TIME:
		dst->time = src->time;
		break;
	case LC_COLLATE:
		dst->tailor = src->tailor;
		dst->collate_c = src->collate_c;
		break;
	case LC_MONETARY:
		dst->mon = src->mon;
		break;
	case LC_MESSAGES:
		copy_str(dst->time.yesexpr, sizeof(dst->time.yesexpr),
		    src->time.yesexpr);
		copy_str(dst->time.noexpr, sizeof(dst->time.noexpr),
		    src->time.noexpr);
		break;
	}
}

static locale_t make_composite(int mask, struct __forma_locale *src,
    locale_t base) {
	if (base == LC_GLOBAL_LOCALE)
		base = NULL;
	if (pool_used >= FORMA_LOC_POOL)
		return NULL;
	int index = pool_used;
	struct __forma_locale_impl *impl = &pool_impl[index];
	*impl = c_impl;
	copy_str(impl->name, sizeof(impl->name), "composite");
	impl->loaded = 1;
	for (int cat = 0; cat < 6; cat++) {
		const struct __forma_locale_impl *from;
		if ((mask & (1 << cat)) != 0) {
			if (src != NULL)
				from = src->impl;
			else if (base != NULL)
				from = base->impl;
			else
				from = cur[cat]->impl;
		} else if (base != NULL) {
			from = base->impl;
		} else {
			from = cur[cat]->impl;
		}
		copy_category(impl, from, cat);
	}
	struct __forma_locale *obj = &pool_obj[index];
	memset(obj, 0, sizeof(*obj));
	obj->components[XLC_COLLATE] = &forma_collate_c;
	obj->utf8 = impl->utf8;
	obj->impl = impl;
	pool_used++;
	return obj;
}

locale_t newlocale(int mask, const char *name, locale_t base) {
	ensure_init();
	if (name != NULL && name[0] == '\0') {
		/* glibc 语义：空名字 = 按环境变量解析（不改变全局状态）。 */
		struct __forma_locale *save[6];
		for (int i = 0; i < 6; i++)
			save[i] = cur[i];
		int ok = from_env(LC_ALL);
		locale_t result = ok ? make_composite(LC_ALL_MASK, NULL, NULL) : NULL;
		for (int i = 0; i < 6; i++)
			cur[i] = save[i];
		return result;
	}
	struct __forma_locale *src = NULL;
	if (name != NULL) {
		src = locale_from_name(name);
		if (src == NULL)
			return NULL;
		if ((mask & LC_ALL_MASK) == LC_ALL_MASK)
			return src;
	}
	return make_composite(mask, src, base);
}

locale_t duplocale(locale_t loc) {
	ensure_init();
	if (loc == NULL || loc == LC_GLOBAL_LOCALE)
		return &c_obj;
	return loc;
}

void freelocale(locale_t loc) { (void)loc; }

locale_t uselocale(locale_t loc) {
	ensure_init();
	locale_t old = cur[LC_CTYPE];
	if (loc == NULL)
		return old;
	if (loc == LC_GLOBAL_LOCALE) {
		for (int i = 0; i < 6; i++)
			cur[i] = &c_obj;
		return old;
	}
	for (int i = 0; i < 6; i++)
		cur[i] = loc;
	return old;
}

/* ---------------- 内部访问器 ---------------- */

const struct __forma_time_data *__forma_time_now(void) {
	ensure_init();
	return &cur[LC_TIME]->impl->time;
}

const struct __forma_time_data *__forma_time_of(locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	return loc != NULL ? &loc->impl->time : __forma_time_now();
}

const struct __forma_num_data *__forma_num_of(locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	return loc != NULL ? &loc->impl->num : &cur[LC_NUMERIC]->impl->num;
}

const struct __forma_mon_data *__forma_mon_of(locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	return loc != NULL ? &loc->impl->mon : &cur[LC_MONETARY]->impl->mon;
}

const struct coll_tailor *__forma_tailor_now(void) {
	ensure_init();
	return cur[LC_COLLATE]->impl->tailor;
}

const struct coll_tailor *__forma_tailor_of(locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	return loc != NULL ? loc->impl->tailor : __forma_tailor_now();
}

int __forma_collate_is_c(locale_t loc) {
	ensure_init();
	if (loc == LC_GLOBAL_LOCALE)
		loc = NULL;
	return loc != NULL ? loc->impl->collate_c : cur[LC_COLLATE]->impl->collate_c;
}

int __forma_locale_is_utf8(void) {
	ensure_init();
	return cur[LC_CTYPE]->impl->utf8;
}

int __formaos_mb_cur_max(void) { return __forma_locale_is_utf8() ? 4 : 1; }

/* FreeBSD regex/glob 只读 components[XLC_COLLATE]->__collate_load_error。 */
struct __forma_locale *__get_locale(void) {
	ensure_init();
	return cur[LC_COLLATE];
}
