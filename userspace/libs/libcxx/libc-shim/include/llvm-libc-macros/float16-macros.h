/* 构建期生成头的替代：libc 的 <charconv> 支持层只在检测到 _Float16 时
 * 才使用 float16。FormaOS 不需要它，保持未定义，走通用模板。 */
#ifndef _FORMA_LIBC_SHIM_FLOAT16_MACROS_H
#define _FORMA_LIBC_SHIM_FLOAT16_MACROS_H
#endif
