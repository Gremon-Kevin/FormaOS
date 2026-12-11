/* FormaOS C 运行时：<termcap.h>（内置 xterm-256color 能力表）。
 *
 * 实现见 libsystem 的 forma_termcap.c。zsh 等程序用它判断是否有 termcap
 * 头并直接使用这里的声明。
 */
#ifndef _FORMA_TERMCAP_H
#define _FORMA_TERMCAP_H

#include <sys/cdefs.h>

__BEGIN_DECLS

int tgetent(char *bp, const char *name);
int tgetnum(char *id);
int tgetflag(char *id);
char *tgetstr(char *id, char **area);
char *tgoto(const char *cap, int col, int row);
int tputs(const char *cp, int affcnt, int (*outc)(int));
char *tparm(const char *cap, long p1, long p2, long p3, long p4, long p5,
    long p6, long p7, long p8, long p9);

__END_DECLS

#endif /* _FORMA_TERMCAP_H */
