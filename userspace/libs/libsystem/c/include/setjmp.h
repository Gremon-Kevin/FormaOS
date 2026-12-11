/* FormaOS C 运行时：<setjmp.h>（x86_64 非局部跳转）。
 *
 * 与 glibc 不同，这里公开自己的 jmp_buf 布局：保存 6 个被调用者保存寄存器、
 * 返回栈指针/返回地址，以及可选的信号掩码（sigsetjmp）。因为所有用户代码
 * 都用本头文件编译，布局内部自洽即可。
 */
#ifndef _FORMA_SETJMP_H
#define _FORMA_SETJMP_H

#include <sys/cdefs.h>
#include <signal.h>

__BEGIN_DECLS

struct __forma_jmp_buf {
	unsigned long __rbx;
	unsigned long __rbp;
	unsigned long __r12;
	unsigned long __r13;
	unsigned long __r14;
	unsigned long __r15;
	unsigned long __rsp; /* 返回后调用者的栈指针 */
	unsigned long __rip; /* 返回地址 */
	sigset_t __mask;
	int __savemask;
	unsigned int __pad;
};

typedef struct __forma_jmp_buf jmp_buf[1];
typedef struct __forma_jmp_buf sigjmp_buf[1];

int setjmp(jmp_buf) __attribute__((__returns_twice__));
int _setjmp(jmp_buf) __attribute__((__returns_twice__));
int sigsetjmp(sigjmp_buf, int) __attribute__((__returns_twice__));
void longjmp(jmp_buf, int) __attribute__((__noreturn__));
void _longjmp(jmp_buf, int) __attribute__((__noreturn__));
void siglongjmp(sigjmp_buf, int) __attribute__((__noreturn__));

__END_DECLS

#endif /* _FORMA_SETJMP_H */
