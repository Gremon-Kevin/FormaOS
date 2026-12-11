// cxxhello — C++ 运行时（libc++/libc++abi）回归：new/delete、异常、RTTI、虚函数，
// 以及 long double 的数学入口（验证 x87 80 位 ABI 与 msun 的 long double 层）。
// 只依赖 <new>/<typeinfo>/<cmath> 与 libsystem 的 write(2)，不需要 stdio。
#include <cmath>
#include <new>
#include <typeinfo>

extern "C" long write(int, const void *, unsigned long);
extern "C" int strcmp(const char *, const char *);
extern "C" void free(void *);
extern "C" char *__cxa_demangle(const char *, char *, unsigned long *, int *);

namespace {

void out(const char *s) {
  unsigned long n = 0;
  while (s[n])
    n++;
  write(1, s, n);
}

struct Base {
  virtual ~Base() = default;
  virtual int value() const { return 1; }
};

struct Derived : Base {
  int value() const override { return 2; }
};

int failures = 0;

void check(bool ok, const char *name) {
  if (!ok) {
    failures++;
    out("FAIL ");
    out(name);
    out("\n");
  }
}

} // namespace

int main() {
  int *p = new int(42);
  check(p != nullptr && *p == 42, "new int");
  delete p;

  int *arr = new int[8];
  for (int i = 0; i < 8; i++)
    arr[i] = i;
  check(arr[7] == 7, "new[]");
  delete[] arr;

  // catch(...)：展开必须走完主程序自己的帧。
  bool any = false;
  try {
    throw 7;
  } catch (...) {
    any = true;
  }
  check(any, "catch-all");

  // 类型匹配：LSDA 里按 type_info 比较。
  bool caught = false;
  try {
    throw 7;
  } catch (int e) {
    caught = (e == 7);
  }
  check(caught, "throw/catch int");

  // 按基类引用捕获派生类对象。
  bool caught_type = false;
  try {
    throw Derived();
  } catch (const Base &b) {
    caught_type = (b.value() == 2);
  }
  check(caught_type, "catch by base ref");

  Base *b = new Derived();
  check(b->value() == 2, "virtual dispatch");
  check(dynamic_cast<Derived *>(b) != nullptr, "dynamic_cast hit");
  check(dynamic_cast<Base *>(b) != nullptr, "dynamic_cast base");
  check(typeid(*b) == typeid(Derived), "typeid of derived");
  delete b;

  Base *plain = new Base();
  check(dynamic_cast<Derived *>(plain) == nullptr, "dynamic_cast miss");
  // typeid 必须在对象存活期间取：delete 之后 chunk 首字会被空闲链表复用，
  // 再读 *plain 的 vptr 就是 UB。
  check(typeid(*plain) == typeid(Base), "typeid");
  delete plain;

  check(typeid(Base) != typeid(Derived), "typeid distinct");

  // __cxa_demangle：真实 demangler（依赖 stdio 的 snprintf 与 malloc）。
  int status = -1;
  char *dem = __cxa_demangle("_Z3foov", nullptr, nullptr, &status);
  check(status == 0 && dem != nullptr, "demangle status");
  if (dem != nullptr) {
    check(strcmp(dem, "foo()") == 0, "demangle text");
    free(dem);
  }

  // long double 的 ABI：x86_64 SysV 上 80 位扩展精度按内存传参，不能靠
  // double 的寄存器约定。这里走 std:: 的 long double 重载，验证 libc++ 的
  // <cmath> 选择与 libsystem 的 long double 层能对上。
  long double root = std::sqrt(2.0L);
  check(std::fabs(root - 1.41421356237309504880L) < 1e-15L, "std::sqrt(long double)");
  long double gamma = std::tgamma(5.0L);
  check(std::fabs(gamma - 24.0L) < 1e-9L, "std::tgamma(long double)");
  check(std::floor(-1.2L) == -2.0L, "std::floor(long double)");
  check(std::pow(2.0L, 10.0L) == 1024.0L, "std::pow(long double)");

  if (failures == 0) {
    out("cxxabi: all ok\n");
    return 0;
  }
  out("cxxabi: FAILED\n");
  return 1;
}
