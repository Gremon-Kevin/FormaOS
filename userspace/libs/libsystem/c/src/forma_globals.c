/* FormaOS C 运行时：两处"一行的上游实现"（P3/P4 收尾）。
 *
 * 上游这两个文件本身没有版权头（内容也不构成可版权表达的独立创作），
 * 为了保持许可清单干净，这里直接写出等价实现并说明来源：
 *   - bzero()：FreeBSD 的 libc/string/bzero.c 只有 `#define BZERO` +
 *     `#include "memset.c"`（复用 memset 的实现）。我们直接调用 libsystem
 *     已导出的 memset。
 *   - signgam：lib/msun/src/s_signgam.c 就是 `int signgam = 0;`，
 *     lgamma()/lgamma_r() 用它报告符号。
 */
#include <string.h>

void bzero(void *dst, size_t len) { memset(dst, 0, len); }

int signgam = 0;
