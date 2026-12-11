/* FormaOS C 运行时：<regex.h>（POSIX regex，字段布局与 FreeBSD 一致）。
 *
 * regex_t 的成员被 regcomp/regexec/regfree 直接访问（re_magic/re_nsub/
 * re_endp/re_g），所以顺序必须保持；re_g 对使用者是不透明指针。
 */
#ifndef _FORMA_REGEX_H
#define _FORMA_REGEX_H

#include <stddef.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

struct re_guts;

typedef struct {
	int re_magic;
	size_t re_nsub;	     /* number of parenthesized subexpressions */
	const char *re_endp; /* end pointer for REG_PEND */
	struct re_guts *re_g; /* none of your business :-) */
} regex_t;

typedef long regoff_t;

typedef struct {
	regoff_t rm_so;
	regoff_t rm_eo;
} regmatch_t;

/* regcomp() flags */
#define REG_BASIC 0000
#define REG_EXTENDED 0001
#define REG_ICASE 0002
#define REG_NOSUB 0004
#define REG_NEWLINE 0010
#define REG_NOSPEC 0020
#define REG_PEND 0040
#define REG_DUMP 0200
#define REG_POSIX 0400

/* regcomp() error codes */
#define REG_ENOSYS (-1)
#define REG_NOMATCH 1
#define REG_BADPAT 2
#define REG_ECOLLATE 3
#define REG_ECTYPE 4
#define REG_EESCAPE 5
#define REG_ESUBREG 6
#define REG_EBRACK 7
#define REG_EPAREN 8
#define REG_EBRACE 9
#define REG_BADBR 10
#define REG_ERANGE 11
#define REG_ESPACE 12
#define REG_BADRPT 13
#define REG_EMPTY 14
#define REG_ASSERT 15
#define REG_INVARG 16
#define REG_ILLSEQ 17

#define REG_ATOI 255
#define REG_ITOA 0400

/* regexec() flags */
#define REG_NOTBOL 00001
#define REG_NOTEOL 00002
#define REG_STARTEND 00004
#define REG_TRACE 00400
#define REG_LARGE 01000
#define REG_BACKR 02000

int regcomp(regex_t *__restrict, const char *__restrict, int);
int regexec(const regex_t *__restrict, const char *__restrict, size_t,
    regmatch_t *__restrict, int);
size_t regerror(int, const regex_t *__restrict, char *__restrict, size_t);
void regfree(regex_t *);

__END_DECLS

#endif /* _FORMA_REGEX_H */
