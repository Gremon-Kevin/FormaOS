/* FormaOS C 运行时：<sys/ioctl.h>（设备控制）。 */
#ifndef _FORMA_SYS_IOCTL_H
#define _FORMA_SYS_IOCTL_H

#include <sys/cdefs.h>
#include <sys/types.h>

__BEGIN_DECLS

struct winsize {
	unsigned short ws_row;
	unsigned short ws_col;
	unsigned short ws_xpixel;
	unsigned short ws_ypixel;
};

#define TIOCGWINSZ 0x5413
#define TIOCSWINSZ 0x5414
#define TIOCGPGRP 0x540F
#define TIOCSPGRP 0x5410
#define TIOCSCTTY 0x540E
#define TIOCNOTTY 0x5422
#define TIOCEXCL 0x540C
#define TIOCNXCL 0x540D
#define FIONREAD 0x541B
#define FIONBIO 0x5421
#define TIOCGETD 0x5424
#define TIOCSETD 0x5423

int ioctl(int, unsigned long, ...);

__END_DECLS

#endif /* _FORMA_SYS_IOCTL_H */
