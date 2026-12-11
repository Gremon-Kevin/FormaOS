/* forma_locale_priv.h —— libsystem locale 数据的内部表示。
 *
 * 对外 <locale.h>/<langinfo.h> 只暴露 POSIX API；locale 数据文件由
 * forma_locale_data.c 从 /System/share/locale/<name>/LC_* 读取（镜像里由
 * tools/gen_locale_data.js 生成）。本头只给 C 运行时内部使用。
 *
 * 数据布局故意用定长字符数组：locale 对象放在 .bss 池里，setlocale 之后
 * 指针在整个进程生命周期内稳定，localeconv()/nl_langinfo() 可以直接返回
 * 内部指针。
 */
#ifndef FORMA_LOCALE_PRIV_H
#define FORMA_LOCALE_PRIV_H

#include <langinfo.h>
#include <locale.h>
#include <stddef.h>
#include <time.h>
#include <wchar.h>

#include "collate.h"

#define FORMA_LOC_NAME 32
#define FORMA_LOC_TEXT 64
#define FORMA_LOC_SHORT 24
#define FORMA_LOC_POOL 28

struct __forma_time_data {
	char day[7][FORMA_LOC_TEXT];
	char abday[7][FORMA_LOC_SHORT];
	char mon[12][FORMA_LOC_TEXT];
	char abmon[12][FORMA_LOC_SHORT];
	char d_t_fmt[FORMA_LOC_TEXT];
	char d_fmt[FORMA_LOC_TEXT];
	char t_fmt[FORMA_LOC_TEXT];
	char t_fmt_ampm[FORMA_LOC_TEXT];
	char am[16];
	char pm[16];
	char date_fmt[FORMA_LOC_TEXT];
	char yesexpr[FORMA_LOC_SHORT];
	char noexpr[FORMA_LOC_SHORT];
};

struct __forma_num_data {
	char decimal_point[8];
	char thousands_sep[16];
	char grouping[16];
};

struct __forma_mon_data {
	char int_curr_symbol[8];
	char currency_symbol[24];
	char mon_decimal_point[8];
	char mon_thousands_sep[16];
	char mon_grouping[16];
	char positive_sign[8];
	char negative_sign[8];
	signed char int_frac_digits;
	signed char frac_digits;
	signed char p_cs_precedes;
	signed char p_sep_by_space;
	signed char n_cs_precedes;
	signed char n_sep_by_space;
	signed char p_sign_posn;
	signed char n_sign_posn;
};

struct __forma_locale_impl {
	char name[FORMA_LOC_NAME];
	char codeset[16];
	/* 1 = 字节/码位比较（C、C.UTF-8）；0 = 用 UCA 权重表。 */
	int collate_c;
	int utf8;
	int loaded;
	const struct coll_tailor *tailor; /* NULL = root */
	struct __forma_time_data time;
	struct __forma_num_data num;
	struct __forma_mon_data mon;
};

/* 当前分类 locale（0..5）与内部访问器。 */
struct __forma_locale *__forma_cur(int category);
const struct __forma_time_data *__forma_time_now(void);
const struct __forma_time_data *__forma_time_of(locale_t loc);
const struct __forma_num_data *__forma_num_of(locale_t loc);
const struct __forma_mon_data *__forma_mon_of(locale_t loc);
struct lconv *__forma_lconv_of(locale_t loc);
const char *__forma_nl_langinfo_of(nl_item item, locale_t loc);

/* 排序：C/C.UTF-8 走码位，其他 locale 走 UCA + tailoring。 */
const struct coll_tailor *__forma_tailor_now(void);
const struct coll_tailor *__forma_tailor_of(locale_t loc);
int __forma_collate_is_c(locale_t loc);
const struct coll_tailor *__forma_tailor_by_name(const char *name);

/* strftime 的内部入口：允许显式指定 LC_TIME 数据（strftime_l）。 */
size_t __forma_strftime(char *dst, size_t cap, const char *fmt,
    const struct tm *tm, const struct __forma_time_data *t);

/* 排序的 locale 版本（_l 变体使用）。 */
int __forma_strcoll_locale(const char *a, const char *b, locale_t loc);
size_t __forma_strxfrm_locale(char *dst, const char *src, size_t n,
    locale_t loc);
int __forma_wcscoll_locale(const wchar_t *a, const wchar_t *b, locale_t loc);
size_t __forma_wcsxfrm_locale(wchar_t *dst, const wchar_t *src, size_t n,
    locale_t loc);

#endif /* FORMA_LOCALE_PRIV_H */
