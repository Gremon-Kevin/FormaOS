/* FormaOS C 运行时：<sys/utsname.h>（uname）。 */
#ifndef _FORMA_SYS_UTSNAME_H
#define _FORMA_SYS_UTSNAME_H

#include <sys/cdefs.h>

__BEGIN_DECLS

#define _UTSNAME_LENGTH 65

struct utsname {
	char sysname[_UTSNAME_LENGTH];
	char nodename[_UTSNAME_LENGTH];
	char release[_UTSNAME_LENGTH];
	char version[_UTSNAME_LENGTH];
	char machine[_UTSNAME_LENGTH];
	char domainname[_UTSNAME_LENGTH];
};

int uname(struct utsname *);

__END_DECLS

#endif /* _FORMA_SYS_UTSNAME_H */
