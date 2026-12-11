/* collate.h —— FreeBSD lib/msun|libc 的排序（collate）接口兼容层。
 *
 * 上游 collate.h 属于 xlocale 体系（`struct xlocale_component`、权重表、
 * locale 文件解析）。我们自己的 strcoll/wcscoll 走 UCA（forma_collate.c），
 * 但 FreeBSD regex/glob 只通过这些入口做 `[[.x.]]`/`[[=x=]]` 与范围比较，
 * 因此保留同签名的最小面：
 *   - `__collate_load_error` 恒为 1（表示"xlocale 表未加载"），调用方据此
 *     走字节/rune 比较的退化路径；
 *   - `[[.x.]]` / `[[=x=]]` 在 C locale 下没有定义，返回 0/不匹配；
 *   - `__wcollate_range_cmp` 按无符号码值比较。
 *
 * 保持与上游完全相同的函数名与签名，第三方源文件不需要改动。
 */
#ifndef _FORMA_BSDCOMPAT_COLLATE_H
#define _FORMA_BSDCOMPAT_COLLATE_H

#include <stddef.h>
#include <wchar.h>
#include <sys/cdefs.h>

#define COLLATE_STR_LEN 24

/* 只要 `__collate_load_error` 被读到，其余成员是 C locale 下的死字段。 */
struct xlocale_collate {
	int __collate_load_error;
};

#define XLC_COLLATE 0

/* `__get_locale()` 的返回类型：只有 components[] 会被第三方代码访问；
 * `utf8` 是我们自己的 locale 状态（0 = C/POSIX 字节语义，1 = UTF-8）。
 * `impl` 指向 forma_locale_priv.h 里的完整数据（对外不透明）。 */
struct __forma_locale_impl;
struct __forma_locale {
	void *components[7];
	int utf8;
	struct __forma_locale_impl *impl;
};

int __forma_locale_is_utf8(void);
/* 导出给用户程序（libc++ 的 <locale> 通过 MB_CUR_MAX 宏调用）。
 * 名字不能用 __forma_ 前缀：libsystem.symbols 校验禁止该前缀。 */
int __formaos_mb_cur_max(void);

/* `_CurrentRuneLocale->__encoding` 只在 MB_CUR_MAX > 1 时才被读到；
 * C locale 下 MB_CUR_MAX == 1，短路后不会解引用，但必须能编译。 */
struct _RuneLocale {
	char __encoding[32];
	int __mb_cur_max;
	int __variable;
};

extern struct _RuneLocale forma_c_rune_locale;
#define _CurrentRuneLocale (&forma_c_rune_locale)

__BEGIN_DECLS

struct __forma_locale *__get_locale(void);

size_t __collate_collating_symbol(wchar_t *, size_t, const char *, size_t,
    mbstate_t *);
int __collate_equiv_class(const char *, size_t, mbstate_t *);
int __collate_equiv_value(void *, const wchar_t *, size_t);
size_t __collate_equiv_match(int, wchar_t *, size_t, wchar_t, const char *,
    size_t, mbstate_t *, size_t *);
int __collate_load_tables(const char *);
int __collate_range_cmp(char, char);
int __wcollate_range_cmp(wchar_t, wchar_t);
size_t _collate_wxfrm(struct xlocale_collate *, const wchar_t *, wchar_t *,
    size_t);
size_t _collate_sxfrm(struct xlocale_collate *, const wchar_t *, char *,
    size_t);
void _collate_lookup(struct xlocale_collate *, const wchar_t *, int *, int *,
    int, const int **);

__END_DECLS

#endif /* _FORMA_BSDCOMPAT_COLLATE_H */
