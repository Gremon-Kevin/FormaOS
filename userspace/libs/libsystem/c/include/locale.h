/* FormaOS C 运行时：<locale.h>（POSIX locale 分类状态）。
 *
 * `setlocale` 支持 C/POSIX/C.UTF-8 与镜像里的 locale 数据
 * （/System/share/locale，见 tools/gen_locale_data.js）；不支持的
 * 名字返回 NULL。`newlocale` 返回不可变的分类组合句柄。`localeconv`
 * 从当前 LC_NUMERIC/LC_MONETARY 生成静态结构。
 */
#ifndef _FORMA_LOCALE_H
#define _FORMA_LOCALE_H

#include <sys/cdefs.h>

__BEGIN_DECLS

struct lconv {
	char *decimal_point;
	char *thousands_sep;
	char *grouping;
	char *int_curr_symbol;
	char *currency_symbol;
	char *mon_decimal_point;
	char *mon_thousands_sep;
	char *mon_grouping;
	char *positive_sign;
	char *negative_sign;
	char int_frac_digits;
	char frac_digits;
	char p_cs_precedes;
	char p_sep_by_space;
	char n_cs_precedes;
	char n_sep_by_space;
	char p_sign_posn;
	char n_sign_posn;
	char int_p_cs_precedes;
	char int_p_sep_by_space;
	char int_n_cs_precedes;
	char int_n_sep_by_space;
	char int_p_sign_posn;
	char int_n_sign_posn;
};

#define LC_ALL 6
#define LC_COLLATE 3
#define LC_CTYPE 0
#define LC_MONETARY 4
#define LC_NUMERIC 1
#define LC_TIME 2
#define LC_MESSAGES 5

/* glibc 风格的 category mask（libc++ 的 newlocale 参数）。 */
#define LC_CTYPE_MASK (1 << 0)
#define LC_NUMERIC_MASK (1 << 1)
#define LC_TIME_MASK (1 << 2)
#define LC_COLLATE_MASK (1 << 3)
#define LC_MONETARY_MASK (1 << 4)
#define LC_MESSAGES_MASK (1 << 5)
#define LC_PAPER_MASK (1 << 6)
#define LC_NAME_MASK (1 << 7)
#define LC_ADDRESS_MASK (1 << 8)
#define LC_TELEPHONE_MASK (1 << 9)
#define LC_MEASUREMENT_MASK (1 << 10)
#define LC_IDENTIFICATION_MASK (1 << 11)
#define LC_ALL_MASK 0x1fff

#ifndef __forma_locale_t_defined
#define __forma_locale_t_defined
typedef struct __forma_locale *locale_t;
#endif

/* glibc 的“切回全局 locale”哨兵（uselocale）。 */
#define LC_GLOBAL_LOCALE ((locale_t)-1L)

char *setlocale(int, const char *);
struct lconv *localeconv(void);
struct lconv *localeconv_l(locale_t);

locale_t newlocale(int, const char *, locale_t);
locale_t duplocale(locale_t);
void freelocale(locale_t);
locale_t uselocale(locale_t);

__END_DECLS

#endif /* _FORMA_LOCALE_H */
