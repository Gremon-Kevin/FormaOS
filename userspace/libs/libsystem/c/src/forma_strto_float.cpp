// FormaOS C 运行时：正确舍入的 strtod/strtof/strtold 后端（P5c 收尾）。
//
// 为什么是 C++：llvm-libc 的 `__support/str_to_float.h`（Apache-2.0 WITH
// LLVM-exception）已经实现了「十进制/十六进制 → 二进制 + 正确舍入」，libc++
// 的 <charconv> 也用它。与其自己再写一份 Bigint，这里用同一份实现给
// libsystem 的 C 入口做后端——单一实现，且 strtold 得到 80 位正确舍入。
//
// 只做 header-only 的数值转换：不依赖 libc++、异常或 RTTI。
#include <errno.h>

#include "src/__support/str_to_float.h"

namespace {

template <class T>
int parse(const char *s, T *out, long *end) {
  auto r = LIBC_NAMESPACE::internal::strtofloatingpoint<T>(s);
  if (out)
    *out = r.value;
  if (end)
    *end = (long)r.parsed_len;
  if (r.error == ERANGE)
    errno = ERANGE;
  return r.error;
}

} // namespace

extern "C" int __forma_strtod_c(const char *s, double *out, long *end) {
  return parse<double>(s, out, end);
}

extern "C" int __forma_strtof_c(const char *s, float *out, long *end) {
  return parse<float>(s, out, end);
}

extern "C" int __forma_strtold_c(const char *s, long double *out, long *end) {
  return parse<long double>(s, out, end);
}
