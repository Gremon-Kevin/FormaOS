/* FormaOS C 运行时：<grp.h>（组数据库）。 */
#ifndef _FORMA_GRP_H
#define _FORMA_GRP_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

struct group {
	char *gr_name;
	char *gr_passwd;
	gid_t gr_gid;
	char **gr_mem;
};

struct group *getgrnam(const char *);
struct group *getgrgid(gid_t);
int getgrnam_r(const char *, struct group *, char *, size_t,
    struct group **);
int getgrgid_r(gid_t, struct group *, char *, size_t, struct group **);
int getgrouplist(const char *, gid_t, gid_t *, int *);
int getgroups(int, gid_t *);
int setgroups(int, const gid_t *);
int initgroups(const char *, gid_t);

__END_DECLS

#endif /* _FORMA_GRP_H */
