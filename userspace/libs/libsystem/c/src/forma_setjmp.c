/* forma_setjmp.c：x86_64 的 setjmp/longjmp（含 sigsetjmp 的掩码保存）。
 *
 * 用 naked 函数直接读写寄存器：setjmp 必须在**调用者**栈帧上保存返回地址，
 * 否则 longjmp 恢复到已经失效的中间帧会踩坏栈。
 *
 * 布局见 <setjmp.h>：
 *   +0 rbx, +8 rbp, +16 r12, +24 r13, +32 r14, +40 r15,
 *   +48 rsp, +56 rip, +64 sigset_t(32B), +96 savemask, +100 pad
 */
#include <setjmp.h>
#include <signal.h>

#if !defined(__x86_64__)
#error "forma_setjmp.c: only x86_64 is supported"
#endif

/* 保存被调用者保存的寄存器 + 返回栈指针/返回地址。%rdi = env。 */
#define SAVE_REGS                                                \
	"movq %%rbx, 0(%%rdi)\n\t"                               \
	"movq %%rbp, 8(%%rdi)\n\t"                               \
	"movq %%r12, 16(%%rdi)\n\t"                              \
	"movq %%r13, 24(%%rdi)\n\t"                              \
	"movq %%r14, 32(%%rdi)\n\t"                              \
	"movq %%r15, 40(%%rdi)\n\t"                              \
	"leaq 8(%%rsp), %%rax\n\t"                               \
	"movq %%rax, 48(%%rdi)\n\t"                              \
	"movq (%%rsp), %%rax\n\t"                                \
	"movq %%rax, 56(%%rdi)\n\t"                              \
	"movl $0, 96(%%rdi)\n\t"

#define SETJMP_RETURN                                            \
	"xorl %%eax, %%eax\n\t"                                  \
	"ret\n\t"

/* 恢复寄存器并跳到保存的返回地址。%rdi = env，%esi = 返回值。 */
#define RESTORE_REGS                                             \
	"movl %%esi, %%eax\n\t"                                  \
	"testl %%eax, %%eax\n\t"                                 \
	"jne 1f\n\t"                                             \
	"movl $1, %%eax\n\t"                                     \
	"1:\n\t"                                                 \
	"movq 0(%%rdi), %%rbx\n\t"                               \
	"movq 8(%%rdi), %%rbp\n\t"                               \
	"movq 16(%%rdi), %%r12\n\t"                              \
	"movq 24(%%rdi), %%r13\n\t"                              \
	"movq 32(%%rdi), %%r14\n\t"                              \
	"movq 40(%%rdi), %%r15\n\t"                              \
	"movq 56(%%rdi), %%rdx\n\t"                              \
	"movq 48(%%rdi), %%rsp\n\t"                              \
	"jmp *%%rdx\n\t"

__attribute__((naked, returns_twice)) int setjmp(jmp_buf env) {
	__asm__ __volatile__(SAVE_REGS SETJMP_RETURN ::: "rax", "memory");
}

__attribute__((naked, returns_twice)) int _setjmp(jmp_buf env) {
	__asm__ __volatile__(SAVE_REGS SETJMP_RETURN ::: "rax", "memory");
}

__attribute__((naked, noreturn)) void longjmp(jmp_buf env, int val) {
	__asm__ __volatile__(RESTORE_REGS ::: "rax", "rdx", "memory");
}

__attribute__((naked, noreturn)) void _longjmp(jmp_buf env, int val) {
	__asm__ __volatile__(RESTORE_REGS ::: "rax", "rdx", "memory");
}

void __forma_sigjmp_save(jmp_buf env, int savemask);

/* sigsetjmp：naked 汇编先保存调用者上下文，再调用 helper 保存信号掩码。 */
__attribute__((naked, returns_twice)) int sigsetjmp(sigjmp_buf env, int savemask) {
	__asm__ __volatile__(SAVE_REGS
	                     "subq $8, %%rsp\n\t"
	                     "call __forma_sigjmp_save\n\t"
	                     "addq $8, %%rsp\n\t"
	                     "xorl %%eax, %%eax\n\t"
	                     "ret\n\t" ::: "rax", "memory");
}

void __forma_sigjmp_save(jmp_buf env, int savemask) {
	if (!savemask) {
		env[0].__savemask = 0;
		return;
	}
	env[0].__savemask = 1;
	/* set == NULL：只读取当前掩码，不修改。 */
	sigprocmask(SIG_BLOCK, 0, &env[0].__mask);
}

void siglongjmp(sigjmp_buf env, int val) {
	if (env[0].__savemask)
		sigprocmask(SIG_SETMASK, &env[0].__mask, 0);
	longjmp(env, val);
}
