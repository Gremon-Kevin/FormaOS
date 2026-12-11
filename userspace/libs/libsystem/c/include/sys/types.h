/* FormaOS C 运行时：<sys/types.h>（LP64 / SysV x86_64）。
 *
 * 宽度与 userspace/libs/libc（Rust 绑定，Linux 语义）保持一致：
 * off_t/time_t 为 64 位，mode_t 为 32 位。
 */
#ifndef _FORMA_SYS_TYPES_H
#define _FORMA_SYS_TYPES_H

#include <stddef.h>
#include <stdint.h>

typedef long ssize_t;
typedef long off_t;
typedef long time_t;
typedef long clock_t;
typedef long suseconds_t;

typedef int pid_t;
typedef unsigned int id_t;
typedef unsigned int uid_t;
typedef unsigned int gid_t;
typedef unsigned int mode_t;
typedef unsigned long dev_t;
typedef unsigned long ino_t;
/* 必须与 userspace/libs/libc 的 nlink_t = c_ulong 一致（glibc x86_64 也是
 * unsigned long）。写成 unsigned short 会让 struct stat 在 st_mode 处错位，
 * 表现为 S_ISDIR() 恒假（glob 的 GLOB_MARK 就是靠它）。 */
typedef unsigned long nlink_t;
typedef long blksize_t;
typedef long blkcnt_t;
typedef unsigned long fsblkcnt_t;
typedef unsigned long fsfilcnt_t;

typedef char *caddr_t;

/* BSD 传统类型（FreeBSD libc 源码直接使用）。 */
typedef unsigned char u_char;
typedef unsigned short u_short;
typedef unsigned int u_int;
typedef unsigned long u_long;
typedef unsigned short ushort;
typedef unsigned int uint;
typedef unsigned long ulong;
typedef long long quad_t;
typedef unsigned long long u_quad_t;

/* FreeBSD 内部代码（msun/math_private.h）用这两个固定宽度别名。 */
typedef uint32_t u_int32_t;
typedef uint64_t u_int64_t;

#endif /* _FORMA_SYS_TYPES_H */
