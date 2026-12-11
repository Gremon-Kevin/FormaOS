// cxxstltest — P5b：libc++ 的容器/算法/字符串（不依赖 locale/iostream）。
//
// 覆盖：string（SSO/拼接/查找/substr）、vector、deque、list、map/set、
// unordered_map/set、array/bitset、tuple/pair、optional/variant、
// string_view、algorithm（sort/stable_sort/unique/accumulate/minmax_element/
// lower_bound）、function、memory（shared_ptr/unique_ptr/make_shared）、
// numeric（accumulate/iota）、迭代器与移动语义。
//
// 失败打印 "FAIL <name>"；全通过打印 "cxxstl: all ok"。
#include <algorithm>
#include <array>
#include <bitset>
#include <charconv>
#include <complex>
#include <deque>
#include <format>
#include <functional>
#include <list>
#include <map>
#include <memory>
#include <numeric>
#include <optional>
#include <random>
#include <regex>
#include <set>
#include <string>
#include <string_view>
#include <tuple>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <variant>
#include <vector>

extern "C" int printf(const char *, ...);
extern "C" long write(int, const void *, unsigned long);

namespace {

int failures = 0;

void check(bool ok, const char *name) {
  if (!ok) {
    failures++;
    char buf[128];
    int n = printf("FAIL %s\n", name);
    (void)n;
    (void)buf;
  }
}

void out(const char *s) {
  unsigned long n = 0;
  while (s[n])
    n++;
  write(1, s, n);
}

} // namespace

int main() {
  // ---- string ----
  {
    std::string s = "hello";
    s += ", world";
    check(s.size() == 12, "string append size");
    check(s.substr(7) == "world", "string substr");
    check(s.find("world") == 7, "string find");
    check(s.rfind('l') == 10, "string rfind");
    check(s.compare(0, 5, "hello") == 0, "string compare");

    std::string small = "abc"; // SSO 区间
    small.push_back('d');
    check(small == "abcd", "string sso push_back");
    small.insert(2, "XY");
    check(small == "abXYcd", "string insert");
    small.erase(2, 2);
    check(small == "abcd", "string erase");

    std::string joined;
    for (int i = 0; i < 100; i++)
      joined += "x";
    check(joined.size() == 100, "string growth");
    check(std::string("a\0b", 3).size() == 3, "string embedded nul");

    std::string moved = std::move(s);
    check(moved == "hello, world", "string move");
  }

  // ---- vector / deque / list ----
  {
    std::vector<int> v{5, 3, 9, 1, 7};
    std::sort(v.begin(), v.end());
    check(v.front() == 1 && v.back() == 9, "vector sort");
    check(std::is_sorted(v.begin(), v.end()), "vector is_sorted");
    v.push_back(4);
    v.erase(v.begin());
    check(v.size() == 5 && v[0] == 3, "vector erase");
    v.reserve(64);
    check(v.capacity() >= 64, "vector reserve");

    std::deque<int> d;
    for (int i = 0; i < 10; i++) {
      d.push_back(i);
      d.push_front(-i);
    }
    check(d.size() == 20, "deque size");
    check(d.front() == -9 && d.back() == 9, "deque ends");

    std::list<int> l{1, 2, 3};
    l.push_front(0);
    l.remove(2);
    check(l.size() == 3 && l.front() == 0, "list remove");
  }

  // ---- map / set / unordered ----
  {
    std::map<std::string, int> m;
    m["one"] = 1;
    m["two"] = 2;
    m["three"] = 3;
    check(m.size() == 3, "map size");
    check(m.find("two") != m.end() && m["two"] == 2, "map lookup");
    check(m.begin()->first == "one", "map ordered begin");
    m.erase("one");
    check(m.count("one") == 0, "map erase");

    std::set<int> s{4, 2, 4, 8};
    check(s.size() == 3, "set dedup");
    check(*s.begin() == 2, "set ordered");
    check(s.lower_bound(3) != s.end() && *s.lower_bound(3) == 4, "set lower_bound");

    std::unordered_map<int, std::string> um;
    for (int i = 0; i < 50; i++)
      um[i] = std::to_string(i);
    check(um.size() == 50 && um.at(42) == "42", "unordered_map");
    std::unordered_set<int> us{1, 2, 2, 3};
    check(us.size() == 3, "unordered_set dedup");
  }

  // ---- array / bitset / tuple / pair ----
  {
    std::array<int, 4> a{{1, 2, 3, 4}};
    check(std::accumulate(a.begin(), a.end(), 0) == 10, "array accumulate");
    std::bitset<8> b;
    b.set(3);
    b.set(5);
    check(b.count() == 2 && b.test(3) && !b.test(4), "bitset");
    check(b.to_ulong() == 0x28, "bitset value");

    std::tuple<int, std::string, double> t{1, "two", 3.0};
    check(std::get<0>(t) == 1 && std::get<1>(t) == "two", "tuple get");
    check(std::get<2>(t) == 3.0, "tuple double");
    auto p = std::make_pair(7, std::string("x"));
    check(p.first == 7 && p.second == "x", "pair");
  }

  // ---- optional / variant / string_view ----
  {
    std::optional<int> o;
    check(!o.has_value(), "optional empty");
    o = 42;
    check(o.has_value() && *o == 42, "optional value");
    o.reset();
    check(o.value_or(9) == 9, "optional value_or");

    std::variant<int, std::string> var = std::string("sv");
    check(std::holds_alternative<std::string>(var), "variant holds");
    check(std::get<std::string>(var) == "sv", "variant get");
    var = 5;
    check(std::get<int>(var) == 5, "variant int");

    std::string_view sv("abcdef", 3);
    check(sv.size() == 3 && sv == "abc", "string_view");
    check(sv.substr(1) == "bc", "string_view substr");
  }

  // ---- algorithm ----
  {
    std::vector<int> v{5, 1, 3, 3, 9, 1};
    std::stable_sort(v.begin(), v.end());
    check(v == (std::vector<int>{1, 1, 3, 3, 5, 9}), "stable_sort");
    auto last = std::unique(v.begin(), v.end());
    v.erase(last, v.end());
    check(v == (std::vector<int>{1, 3, 5, 9}), "unique");

    auto mm = std::minmax_element(v.begin(), v.end());
    check(*mm.first == 1 && *mm.second == 9, "minmax_element");
    check(std::count(v.begin(), v.end(), 3) == 1, "count");
    auto it = std::lower_bound(v.begin(), v.end(), 5);
    check(it != v.end() && *it == 5, "lower_bound");
    check(std::binary_search(v.begin(), v.end(), 9), "binary_search");
    std::reverse(v.begin(), v.end());
    check(v.front() == 9, "reverse");
    std::rotate(v.begin(), v.begin() + 1, v.end());
    check(v.back() == 9, "rotate");
    check(std::any_of(v.begin(), v.end(), [](int x) { return x == 5; }), "any_of");
  }

  // ---- function / memory ----
  {
    std::function<int(int, int)> add = [](int a, int b) { return a + b; };
    check(add(2, 3) == 5, "function lambda");
    std::function<int(int)> twice = [&](int x) { return add(x, x); };
    check(twice(4) == 8, "function capture");

    auto up = std::make_unique<int>(7);
    check(*up == 7, "unique_ptr");
    auto sh1 = std::make_shared<std::string>("shared");
    auto sh2 = sh1;
    check(sh1.use_count() == 2 && *sh2 == "shared", "shared_ptr");
  }

  // ---- string conversions (整数) ----
  {
    check(std::stoi("123") == 123, "stoi");
    check(std::stol("-456") == -456L, "stol");
    check(std::to_string(9876) == "9876", "to_string int");
    check(std::to_string(-1.5) == "-1.500000", "to_string double");
  }

  // 判空，避免编译器把未用结果优化掉后行为不可见
  check(!std::string().size(), "empty string");

  // ---- 复数 / 随机数 / 正则（完整 STL 的边角） ----
  {
    std::complex<double> a(1, 2), b(3, 4);
    std::complex<double> c = a * b;
    check(c.real() == -5 && c.imag() == 10, "complex multiply");
    check(std::abs(std::complex<double>(3, 4)) == 5.0, "complex abs");

    std::mt19937 rng1(12345), rng2(12345);
    bool same = true;
    for (int i = 0; i < 16; i++)
      if (rng1() != rng2())
        same = false;
    check(same, "mt19937 deterministic");
    std::uniform_int_distribution<int> dist(1, 6);
    int roll = dist(rng1);
    check(roll >= 1 && roll <= 6, "uniform_int_distribution range");

    std::regex re("([a-z]+)-([0-9]+)");
    std::smatch m;
    std::string text = "id=abc-123;";
    check(std::regex_search(text, m, re), "regex_search");
    check(m.size() == 3 && m[1] == "abc" && m[2] == "123", "regex groups");
    check(std::regex_match(std::string("abc"), std::regex("a.c")), "regex_match dot");
    check(std::regex_replace(std::string("a1b2"), std::regex("[0-9]"), "#") == "a#b#",
          "regex_replace");
  }

  // ---- <charconv>（整数 + 浮点） ----
  {
    char buf[64];
    auto r = std::to_chars(buf, buf + sizeof(buf), 12345);
    check(r.ec == std::errc{} && std::string(buf, r.ptr) == "12345", "to_chars int");

    int iv = 0;
    const char *s = "-987x";
    auto fr = std::from_chars(s, s + 4, iv);
    check(fr.ec == std::errc{} && iv == -987 && fr.ptr == s + 4, "from_chars int");

    const char *bad = "zz";
    auto br = std::from_chars(bad, bad + 2, iv);
    check(br.ec == std::errc::invalid_argument, "from_chars invalid");

    auto dr = std::to_chars(buf, buf + sizeof(buf), 3.5);
    check(dr.ec == std::errc{} && std::string(buf, dr.ptr) == "3.5", "to_chars double");

    double dv = 0;
    const char *ds = "3.25rest";
    auto dfr = std::from_chars(ds, ds + 9, dv);
    check(dfr.ec == std::errc{} && dv == 3.25, "from_chars double");

    const char *ds2 = "1e400";
    auto ofr = std::from_chars(ds2, ds2 + 5, dv);
    check(ofr.ec == std::errc::result_out_of_range, "from_chars overflow");

    auto lr = std::to_chars(buf, buf + sizeof(buf), 2.5f);
    check(lr.ec == std::errc{} && std::string(buf, lr.ptr) == "2.5", "to_chars float");
    float fv = 0;
    const char *fs = "2.5";
    auto ffr = std::from_chars(fs, fs + 3, fv);
    check(ffr.ec == std::errc{} && fv == 2.5f, "from_chars float");
  }

  // ---- <format>（C++20/23 文本格式化，数字走过 charconv） ----
  {
    check(std::format("{} {}", 42, "hi") == "42 hi", "format placeholder");
    check(std::format("{:.2f}", 3.14159) == "3.14", "format float precision");
    check(std::format("{:#x}", 255) == "0xff", "format hex");
    check(std::format("{:>6}", "ab") == "    ab", "format align");
    check(std::format("{}-{}", std::string("x"), 7) == "x-7", "format string arg");
  }

  if (failures == 0) {
    out("cxxstl: all ok\n");
    return 0;
  }
  printf("cxxstl: FAILED (%d)\n", failures);
  return 1;
}
