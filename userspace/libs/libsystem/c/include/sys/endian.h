/* FormaOS C 运行时：<sys/endian.h>（转发到 <machine/endian.h>）。 */
#ifndef _FORMA_SYS_ENDIAN_H
#define _FORMA_SYS_ENDIAN_H

#include <machine/endian.h>
#include <stdint.h>

static __inline uint16_t htobe16(uint16_t v) { return v; }
static __inline uint16_t htole16(uint16_t v) { return v; }
static __inline uint16_t be16toh(uint16_t v) { return v; }
static __inline uint16_t le16toh(uint16_t v) { return v; }
static __inline uint32_t htobe32(uint32_t v) { return v; }
static __inline uint32_t htole32(uint32_t v) { return v; }
static __inline uint32_t be32toh(uint32_t v) { return v; }
static __inline uint32_t le32toh(uint32_t v) { return v; }
static __inline uint64_t htobe64(uint64_t v) { return v; }
static __inline uint64_t htole64(uint64_t v) { return v; }
static __inline uint64_t be64toh(uint64_t v) { return v; }
static __inline uint64_t le64toh(uint64_t v) { return v; }

#endif /* _FORMA_SYS_ENDIAN_H */
