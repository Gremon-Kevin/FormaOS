/* FormaOS C 运行时：<wctype.h>（C locale 的宽字符分类）。
 *
 * 类型 wctype_t/wctrans_t 与 wint_t 由 <wchar.h> 提供（唯一定义）；
 * `wctype()` 把类名映射成句柄，`iswctype()` 按 ASCII 判定。
 */
#ifndef _FORMA_WCTYPE_H
#define _FORMA_WCTYPE_H

#include <sys/cdefs.h>
#include <wchar.h>

__BEGIN_DECLS

wctype_t wctype(const char *);
int iswctype(wint_t, wctype_t);

int iswalpha(wint_t);
int iswdigit(wint_t);
int iswalnum(wint_t);
int iswspace(wint_t);
int iswupper(wint_t);
int iswlower(wint_t);
int iswprint(wint_t);
int iswpunct(wint_t);
int iswcntrl(wint_t);
int iswxdigit(wint_t);
int iswblank(wint_t);
int iswgraph(wint_t);
wint_t towlower(wint_t);
wint_t towupper(wint_t);

wctrans_t wctrans(const char *);
wint_t towctrans(wint_t, wctrans_t);

__END_DECLS

#endif /* _FORMA_WCTYPE_H */
