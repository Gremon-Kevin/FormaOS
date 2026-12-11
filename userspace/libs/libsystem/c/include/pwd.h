/* FormaOS C 运行时：<pwd.h>（glob 的 GLOB_TILDE 需要 getpwnam）。
 *
 * 只声明 libsystem 已有的入口；结构体按 Linux/glibc x86_64 布局。
 */
#ifndef _FORMA_PWD_H
#define _FORMA_PWD_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

struct passwd {
	char *pw_name;
	char *pw_passwd;
	uid_t pw_uid;
	gid_t pw_gid;
	char *pw_gecos;
	char *pw_dir;
	char *pw_shell;
};

struct passwd *getpwnam(const char *);
struct passwd *getpwuid(uid_t);

__END_DECLS

#endif /* _FORMA_PWD_H */
