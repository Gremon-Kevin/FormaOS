/* FormaOS C 运行时：<stdarg.h>（编译器内建）。 */
#ifndef _FORMA_STDARG_H
#define _FORMA_STDARG_H

typedef __builtin_va_list va_list;

#define va_start(ap, last) __builtin_va_start(ap, last)
#define va_end(ap) __builtin_va_end(ap)
#define va_arg(ap, type) __builtin_va_arg(ap, type)
#define va_copy(dst, src) __builtin_va_copy(dst, src)

#endif /* _FORMA_STDARG_H */
