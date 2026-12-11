/* FormaOS C 运行时：<machine/endian.h>（x86_64 小端）。
 *
 * FreeBSD 的 math_private.h 只用 BYTE_ORDER/BIG_ENDIAN/LITTLE_ENDIAN 做
 * 编译期分支；字节序转换宏一并给出，避免第三方代码另找 <endian.h>。
 */
#ifndef _FORMA_MACHINE_ENDIAN_H
#define _FORMA_MACHINE_ENDIAN_H

#include <stdint.h>

#define _LITTLE_ENDIAN 1234
#define _BIG_ENDIAN 4321
#define _PDP_ENDIAN 3412

#define LITTLE_ENDIAN _LITTLE_ENDIAN
#define BIG_ENDIAN _BIG_ENDIAN
#define PDP_ENDIAN _PDP_ENDIAN

#define BYTE_ORDER LITTLE_ENDIAN
#define _BYTE_ORDER BYTE_ORDER
#define __BYTE_ORDER BYTE_ORDER

static __inline uint16_t __bswap16(uint16_t v) { return (uint16_t)(v << 8 | v >> 8); }
static __inline uint32_t __bswap32(uint32_t v) {
	return ((v & 0x000000ffu) << 24) | ((v & 0x0000ff00u) << 8) |
	       ((v & 0x00ff0000u) >> 8) | ((v & 0xff000000u) >> 24);
}
static __inline uint64_t __bswap64(uint64_t v) {
	return ((uint64_t)__bswap32((uint32_t)v) << 32) | __bswap32((uint32_t)(v >> 32));
}

#endif /* _FORMA_MACHINE_ENDIAN_H */
