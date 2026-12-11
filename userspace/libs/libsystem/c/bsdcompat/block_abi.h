/* block_abi.h —— FreeBSD Blocks ABI 的最小兼容头（无 -fblocks 时用结构体形式）。
 *
 * 内容与 FreeBSD lib/libc/include/block_abi.h 等价；glob.c 无条件包含它，
 * 只有 GLOB_ERR_BLOCK（Blocks 回调）路径才会真正调用 block。
 */
#ifndef _FORMA_BSDCOMPAT_BLOCK_ABI_H
#define _FORMA_BSDCOMPAT_BLOCK_ABI_H

#ifdef __BLOCKS__
#define DECLARE_BLOCK(retTy, name, argTys, ...) retTy(^name)(argTys, ##__VA_ARGS__)
#define CALL_BLOCK(name, ...) (name)(__VA_ARGS__)
#else
#define DECLARE_BLOCK(retTy, name, argTys, ...) \
	struct {                                \
		void *isa;                      \
		int flags;                      \
		int reserved;                   \
		retTy (*invoke)(void *, ...);   \
	} *name
#define CALL_BLOCK(name, ...) (name)->invoke(name, __VA_ARGS__)
#endif

#define GET_BLOCK_FUNCTION(x)                                        \
	(((struct {                                                  \
		void *isa;                                           \
		int flags;                                           \
		int reserved;                                        \
		void (*invoke)(void *, ...);                         \
	} *)(void *)x)->invoke)

#endif /* _FORMA_BSDCOMPAT_BLOCK_ABI_H */
