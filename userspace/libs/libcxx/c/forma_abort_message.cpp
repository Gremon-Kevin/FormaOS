// libc++abi 的 FormaOS 垫片：abort_message 与 __cxa_thread_atexit。
//
// 为什么自己写：
//   * 上游 abort_message.cpp 依赖 <cstdio> 的 vfprintf（P2 才有）；
//   * libsystem 已导出 __cxa_thread_atexit_impl，本 DSO 不能再定义一份，
//     但编译器会为带析构的 thread_local 引用 __cxa_thread_atexit，
//     所以这里做一次转发。
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>

extern "C" long write(int, const void *, unsigned long);
extern "C" void abort(void) __attribute__((noreturn));
extern "C" int __cxa_thread_atexit_impl(void (*)(void *), void *, void *);

namespace {

void put(const char *s, unsigned long n) {
  while (n > 0) {
    long w = write(2, s, n);
    if (w <= 0)
      break;
    s += (unsigned long)w;
    n -= (unsigned long)w;
  }
}

void put_str(const char *s) {
  unsigned long n = 0;
  while (s[n])
    n++;
  put(s, n);
}

void put_uint(unsigned long v, unsigned base, bool upper) {
  char buf[32];
  int i = 0;
  const char *digits = upper ? "0123456789ABCDEF" : "0123456789abcdef";
  if (v == 0) {
    put("0", 1);
    return;
  }
  while (v && i < (int)sizeof(buf)) {
    buf[i++] = digits[v % base];
    v /= base;
  }
  while (i > 0)
    put(&buf[--i], 1);
}

// 只支持 libc++abi 实际用到的格式：%s %d %u %ld %lu %p %c %%
void vformat(const char *fmt, va_list ap) {
  for (const char *p = fmt; *p; p++) {
    if (*p != '%') {
      put(p, 1);
      continue;
    }
    bool is_long = false;
    const char *spec = ++p;
    if (*spec == 'l') {
      is_long = true;
      spec++;
    }
    switch (*spec) {
    case 's': {
      const char *s = va_arg(ap, const char *);
      put_str(s ? s : "(null)");
      break;
    }
    case 'c': {
      char c = static_cast<char>(va_arg(ap, int));
      put(&c, 1);
      break;
    }
    case 'd': {
      long v = is_long ? va_arg(ap, long) : va_arg(ap, int);
      if (v < 0) {
        put("-", 1);
        v = -v;
      }
      put_uint((unsigned long)v, 10, false);
      break;
    }
    case 'u':
      put_uint(is_long ? va_arg(ap, unsigned long) : va_arg(ap, unsigned int), 10, false);
      break;
    case 'p':
      put("0x", 2);
      put_uint((unsigned long)(uintptr_t)va_arg(ap, void *), 16, false);
      break;
    case '%':
      put("%", 1);
      break;
    default:
      put("%", 1);
      put(spec, 1);
      break;
    }
    p = spec;
  }
}

} // namespace

// 上游符号名是 __abort_message（见 libcxxabi/src/abort_message.h）。
extern "C" [[noreturn]] void __abort_message(const char *format, ...) {
  put("libc++abi: ", 11);
  va_list ap;
  va_start(ap, format);
  vformat(format, ap);
  va_end(ap);
  put("\n", 1);
  abort();
}

extern "C" int __cxa_thread_atexit(void (*dtor)(void *), void *obj, void *dso) {
  return __cxa_thread_atexit_impl(dtor, obj, dso);
}

// <assert.h> 的后端：libc++abi 与 libc++ 头文件都会用到。
extern "C" void __assert_fail(const char *expr, const char *file, unsigned int line,
                              const char *func) {
  put("assertion failed: ", 18);
  put_str(expr);
  put(" at ", 4);
  put_str(file);
  put(":", 1);
  put_uint(line, 10, false);
  put(" in ", 4);
  put_str(func);
  put("\n", 1);
  abort();
}
