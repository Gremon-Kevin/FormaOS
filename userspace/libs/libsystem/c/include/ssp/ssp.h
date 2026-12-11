/* FormaOS C 运行时：<ssp/ssp.h> 空实现。
 *
 * FreeBSD 的 FORTIFY 包装不需要：我们用 -fno-stack-protector，
 * 且 mempcpy 只在编译期 include 这个头。
 */
#ifndef _FORMA_SSP_SSP_H
#define _FORMA_SSP_SSP_H

#endif /* _FORMA_SSP_SSP_H */
