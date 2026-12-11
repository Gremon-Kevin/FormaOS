/* FormaOS C 运行时：<glob.h>（POSIX glob）。
 *
 * 与 FreeBSD 的 glob_t 相比少两样：Blocks 回调（`gl_errblk`）用 void* 代替，
 * `glob_b` 不在头里声明。其余字段顺序/语义与 FreeBSD 一致，
 * glob.c 直接用这些成员。
 */
#ifndef _FORMA_GLOB_H
#define _FORMA_GLOB_H

#include <stddef.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

struct stat;
struct dirent;

typedef struct {
	size_t gl_pathc; /* Count of total paths so far. */
	size_t gl_matchc; /* Count of paths matching pattern. */
	size_t gl_offs;	 /* Reserved at beginning of gl_pathv. */
	int gl_flags;	 /* Copy of flags parameter to glob. */
	char **gl_pathv; /* List of paths matching pattern. */
	int (*gl_errfunc)(const char *, int);
	void *gl_errblk;
	void (*gl_closedir)(void *);
	struct dirent *(*gl_readdir)(void *);
	void *(*gl_opendir)(const char *);
	int (*gl_lstat)(const char *, struct stat *);
	int (*gl_stat)(const char *, struct stat *);
} glob_t;

#define GLOB_APPEND 0x0001
#define GLOB_DOOFFS 0x0002
#define GLOB_ERR 0x0004
#define GLOB_MARK 0x0008
#define GLOB_NOCHECK 0x0010
#define GLOB_NOSORT 0x0020
#define GLOB_NOESCAPE 0x2000

#define GLOB_NOSPACE (-1)
#define GLOB_ABORTED (-2)
#define GLOB_NOMATCH (-3)
#define GLOB_NOSYS (-4)

#define GLOB_ALTDIRFUNC 0x0040
#define GLOB_BRACE 0x0080
#define GLOB_MAGCHAR 0x0100
#define GLOB_NOMAGIC 0x0200
#define GLOB_QUOTE 0x0400
#define GLOB_TILDE 0x0800
#define GLOB_LIMIT 0x1000

#define GLOB_ABEND GLOB_ABORTED

/* 内部标志：错误回调是 Blocks 形式（glob.c 用）。 */
#define _GLOB_ERR_BLOCK 0x08000000

int glob(const char *__restrict, int, int (*)(const char *, int),
    glob_t *__restrict);
void globfree(glob_t *);

__END_DECLS

#endif /* _FORMA_GLOB_H */
