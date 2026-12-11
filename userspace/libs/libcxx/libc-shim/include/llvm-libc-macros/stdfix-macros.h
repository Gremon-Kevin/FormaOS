/* 构建期生成头的替代：不启用 float128 / fixed-point 路径。
 * libc 的 __support 用 #ifdef 判断，未定义即走普通 double/long double 分支。 */
#ifndef _FORMA_LIBC_SHIM_STDFIX_MACROS_H
#define _FORMA_LIBC_SHIM_STDFIX_MACROS_H
#endif
