/* FormaOS C 运行时：<limits.h>（LP64）。 */
#ifndef _FORMA_LIMITS_H
#define _FORMA_LIMITS_H

#define CHAR_BIT 8
#define SCHAR_MIN (-128)
#define SCHAR_MAX 127
#define UCHAR_MAX 255
#define CHAR_MIN SCHAR_MIN
#define CHAR_MAX SCHAR_MAX

#define SHRT_MIN (-32768)
#define SHRT_MAX 32767
#define USHRT_MAX 65535

#define INT_MIN (-2147483647 - 1)
#define INT_MAX 2147483647
#define UINT_MAX 4294967295U

#define LONG_MIN (-9223372036854775807L - 1)
#define LONG_MAX 9223372036854775807L
#define ULONG_MAX 18446744073709551615UL

#define LLONG_MIN (-9223372036854775807LL - 1)
#define LLONG_MAX 9223372036854775807LL
#define ULLONG_MAX 18446744073709551615ULL

#define MB_LEN_MAX 4
/* FreeBSD 的 fnmatch/regcomp 用它做 [[:alpha:]] 类名缓冲。 */
#define CHARCLASS_NAME_MAX 14
/* glob 的 GLOB_TILDE 会读它（只做上界检查）。 */
#define ARG_MAX 262144
/* POSIX 路径/文件名上界（与内核 VFS 一致）。 */
#define PATH_MAX 1024
#define NAME_MAX 255
#define PIPE_BUF 4096
#define _POSIX_PATH_MAX 256
/* POSIX2 正则重复次数上限（RE_DUP_MAX）。 */
#define _POSIX2_RE_DUP_MAX 255
#define RE_DUP_MAX 255

/* FreeBSD 把这两个放在 <sys/limits.h>；strspn/strcspn/strlen 直接使用。 */
#define WORD_BIT 32
#define LONG_BIT 64

#endif /* _FORMA_LIMITS_H */
