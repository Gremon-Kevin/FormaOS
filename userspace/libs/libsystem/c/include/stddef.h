/* FormaOS C 运行时：标准头（编译器内建类型，不依赖宿主 libc）。 */
#ifndef _FORMA_STDDEF_H
#define _FORMA_STDDEF_H

typedef __SIZE_TYPE__ size_t;
typedef __PTRDIFF_TYPE__ ptrdiff_t;

#ifndef __cplusplus
typedef __WCHAR_TYPE__ wchar_t;
#endif

/* 与 C11 一致：至少能容纳 long long 与 long double 的对齐要求。 */
typedef struct {
	long long __max_align_ll;
	long double __max_align_ld;
} max_align_t;

#ifndef NULL
#ifdef __cplusplus
/* C++ 里 (void*)0 不能隐式转成具体指针类型；用编译器的 __null。 */
#define NULL __null
#else
#define NULL ((void *)0)
#endif
#endif

#define offsetof(type, member) __builtin_offsetof(type, member)

#endif /* _FORMA_STDDEF_H */
