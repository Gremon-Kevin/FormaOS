/* FormaOS C 运行时：<sys/statvfs.h>（布局与 libsystem 的 Rust statvfs 一致）。 */
#ifndef _FORMA_SYS_STATVFS_H
#define _FORMA_SYS_STATVFS_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

struct statvfs {
	unsigned long f_bsize;
	unsigned long f_frsize;
	fsblkcnt_t f_blocks;
	fsblkcnt_t f_bfree;
	fsblkcnt_t f_bavail;
	fsfilcnt_t f_files;
	fsfilcnt_t f_ffree;
	fsfilcnt_t f_favail;
	unsigned long f_fsid;
	unsigned long f_flag;
	unsigned long f_namemax;
	int __f_spare[6];
};

int statvfs(const char *__restrict, struct statvfs *);
int fstatvfs(int, struct statvfs *);

__END_DECLS

#endif /* _FORMA_SYS_STATVFS_H */
