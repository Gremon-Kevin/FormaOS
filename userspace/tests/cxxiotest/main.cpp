// cxxiotest — P5c：<iostream>/<sstream>/<fstream>/<iomanip>/<filesystem>/<chrono>
// 以及 classic locale 的数值格式化。
//
// 全通过打印 "cxxio: all ok"；失败打印 "FAIL <name>"。
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <exception>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <locale>
#include <sstream>
#include <string>
#include <vector>

extern "C" long write(int, const void *, unsigned long);

namespace {

int failures = 0;

void check(bool ok, const char *name) {
  if (!ok) {
    failures++;
    std::printf("FAIL %s\n", name);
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
  // ---- ostringstream：数值/宽度/精度/进制 ----
  {
    std::ostringstream os;
    os << 42 << " " << -7 << " " << 3.5;
    check(os.str() == "42 -7 3.5", "ostream basic");

    std::ostringstream hex;
    hex << std::hex << 255 << " " << std::oct << 8;
    check(hex.str() == "ff 10", "ostream hex/oct");

    std::ostringstream fixed;
    fixed << std::fixed << std::setprecision(2) << 3.14159;
    check(fixed.str() == "3.14", "ostream fixed precision");

    std::ostringstream width;
    width << std::setw(6) << std::left << "ab" << "|";
    check(width.str() == "ab    |", "ostream setw/left");

    std::ostringstream fill;
    fill << std::setfill('0') << std::setw(5) << 42;
    check(fill.str() == "00042", "ostream setfill");

    std::ostringstream sci;
    sci << std::scientific << std::setprecision(1) << 1234.5;
    check(sci.str() == "1.2e+03" || sci.str() == "1.23e+03", "ostream scientific");

    std::ostringstream bools;
    bools << std::boolalpha << true << " " << false;
    check(bools.str() == "true false", "ostream boolalpha");
  }

  // ---- istringstream：提取 ----
  {
    std::istringstream is("42 hello 3.5");
    int i = 0;
    std::string s;
    double d = 0;
    is >> i >> s >> d;
    check(i == 42 && s == "hello" && d == 3.5, "istream extract");
    check(!is.fail(), "istream ok state");

    std::istringstream nums("10 20 30");
    std::vector<int> v;
    int x;
    while (nums >> x)
      v.push_back(x);
    check(v.size() == 3 && v[2] == 30, "istream loop");

    std::istringstream bad("abc");
    int y = 0;
    bad >> y;
    check(bad.fail(), "istream failbit");
  }

  // ---- stringstream 双向 ----
  {
    std::stringstream ss;
    ss << "x=" << 12;
    check(ss.str() == "x=12", "stringstream out");
    std::stringstream in("1 2 3");
    int a, b, c;
    in >> a >> b >> c;
    check(a + b + c == 6, "stringstream in");
  }

  // ---- fstream ----
  {
    const char *path = "/tmp/cxxiotest.txt";
    {
      std::ofstream ofs(path, std::ios::out | std::ios::trunc);
      check(ofs.good(), "ofstream open");
      ofs << "line1\n"
          << 123 << "\n"
          << 4.5 << "\n";
      check(ofs.good(), "ofstream write");
    }
    {
      std::ifstream ifs(path);
      check(ifs.good(), "ifstream open");
      std::string line;
      std::getline(ifs, line);
      check(line == "line1", "ifstream line1");
      int n = 0;
      ifs >> n;
      check(n == 123, "ifstream int");
      double d = 0;
      ifs >> d;
      check(d == 4.5, "ifstream double");
    }
    std::remove(path);
  }

  // ---- <filesystem> ----
  {
    namespace fs = std::filesystem;
    std::error_code ec;
    fs::path dir = "/tmp/cxxio_fs";
    fs::remove_all(dir, ec);
    check(fs::create_directory(dir, ec), "fs create_directory");

    fs::path file = dir / "a.txt";
    {
      std::ofstream ofs(file);
      ofs << "hello";
    }
    check(fs::exists(file), "fs exists");
    check(fs::is_regular_file(file), "fs is_regular_file");
    check(fs::file_size(file) == 5, "fs file_size");

    int count = 0;
    for (const auto &entry : fs::directory_iterator(dir))
      count++;
    check(count == 1, "fs directory_iterator");

    fs::path sub = dir / "sub";
    check(fs::create_directory(sub, ec), "fs create sub");
    fs::rename(file, sub / "b.txt", ec);
    check(!ec && fs::exists(sub / "b.txt"), "fs rename");

    fs::remove_all(dir, ec);
    check(!fs::exists(dir), "fs remove_all");
  }

  // ---- <chrono> ----
  {
    auto t1 = std::chrono::system_clock::now();
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(t1.time_since_epoch()).count();
    check(ms > 0, "chrono system_clock");
    auto s1 = std::chrono::steady_clock::now();
    auto s2 = std::chrono::steady_clock::now();
    check(s2 >= s1, "chrono steady_clock order");
    auto secs = std::chrono::duration_cast<std::chrono::seconds>(std::chrono::milliseconds(2500)).count();
    check(secs == 2, "chrono duration_cast");
  }

  // ---- std::chrono 时区数据库（完整 libc++：tzdb/locate_zone/zoned_time） ----
  {
    using namespace std::chrono;
    try {
      const tzdb &db = get_tzdb();
      check(!db.version.empty(), "tzdb version");
      check(db.zones.size() > 300, "tzdb zones loaded");
      check(db.links.size() > 100, "tzdb links loaded");

      const time_zone *sh = db.locate_zone("Asia/Shanghai");
      check(sh != nullptr, "tzdb locate_zone Asia/Shanghai");
      if (sh) {
        check(sh->name() == "Asia/Shanghai", "tzdb zone name");
        auto info = sh->get_info(sys_seconds{seconds{1700000000}});
        check(info.offset == seconds{8 * 3600}, "tzdb Shanghai offset");
        check(info.abbrev == "CST", "tzdb Shanghai abbrev");
        check(sh->get_info(sys_seconds{seconds{0}}).offset == seconds{8 * 3600},
              "tzdb Shanghai historical offset");
      }

      // 别名（link）：US/Eastern -> America/New_York
      const time_zone *east = locate_zone("US/Eastern");
      check(east != nullptr && east->name() == "America/New_York", "tzdb link US/Eastern");

      zoned_time<seconds> summer{"America/New_York", sys_seconds{seconds{1688212800}}};
      check(summer.get_info().offset == seconds{-4 * 3600}, "zoned_time NY EDT offset");
      check(summer.get_info().abbrev == "EDT", "zoned_time NY EDT abbrev");
      zoned_time<seconds> winter{"America/New_York", sys_seconds{seconds{1700000000}}};
      check(winter.get_info().offset == seconds{-5 * 3600}, "zoned_time NY EST offset");

      // local_time → sys_time 往返
      auto lt = summer.get_local_time();
      check(zoned_time<seconds>{"America/New_York", lt}.get_sys_time() ==
                summer.get_sys_time(),
            "zoned_time local roundtrip");

      // current_zone() 读 TZ 环境变量（Linux 语义）
      setenv("TZ", "Asia/Shanghai", 1);
      check(current_zone()->name() == "Asia/Shanghai", "tzdb current_zone from TZ");
      setenv("TZ", "UTC", 1);
    } catch (const std::exception &e) {
      std::printf("tzdb exception: %s\n", e.what());
      check(false, "tzdb init");
    }
  }

  // ---- classic locale ----
  {
    std::locale loc("C");
    check(std::use_facet<std::numpunct<char>>(loc).decimal_point() == '.',
          "locale C numpunct");
    std::ostringstream os;
    os.imbue(loc);
    os << 1234.5;
    check(os.str() == "1234.5", "imbue C locale formatting");
  }

  // ---- 宽字符串（C locale：一字节一字符） ----
  {
    std::wstring w = L"hello";
    w += L", world";
    check(w.size() == 12, "wstring size");
    check(w.substr(7) == L"world", "wstring substr");
    std::wostringstream wos;
    wos << 42 << L" " << w;
    check(wos.str() == L"42 hello, world", "wostream");
  }

  // ---- long double 的 printf（%Lf/%Le/%Lg/%La，精确 80 位展开） ----
  {
    char b[64];
    std::snprintf(b, sizeof b, "%Lf", 1.5L);
    check(std::string(b) == "1.500000", "printf %Lf 1.5");
    std::snprintf(b, sizeof b, "%.20Lf", 0.1L);
    check(std::string(b) == "0.10000000000000000000", "printf %.20Lf 0.1L");
    std::snprintf(b, sizeof b, "%Le", 1e400L);
    check(std::string(b) == "1.000000e+400", "printf %Le 1e400L");
    std::snprintf(b, sizeof b, "%Lg", 1e400L);
    check(std::string(b) == "1e+400", "printf %Lg 1e400L");
    std::snprintf(b, sizeof b, "%La", 1.0L);
    check(std::string(b) == "0x8p-3", "printf %La 1.0L");
    std::snprintf(b, sizeof b, "%La", 1.5L);
    check(std::string(b) == "0xcp-3", "printf %La 1.5L");
    std::snprintf(b, sizeof b, "%.3La", 1.0L);
    check(std::string(b) == "0x8.000p-3", "printf %.3La 1.0L");
    std::snprintf(b, sizeof b, "%La", -2.0L);
    check(std::string(b) == "-0x8p-2", "printf %La -2.0L");
    static char big[8192];
    int n = std::snprintf(big, sizeof big, "%.0Lf", 1e4000L);
    check(n >= 4000, "printf %.0Lf 1e4000L");
  }

  // ---- strtold：80 位正确舍入（与编译器折叠的 long double 常量逐位一致） ----
  {
    check(std::strtold("0.1", nullptr) == 0.1L, "strtold 0.1 exact");
    check(std::strtold("1e400", nullptr) == 1e400L, "strtold 1e400 exact");
    check(std::strtold("1.2345678901234567890123e100", nullptr) ==
              1.2345678901234567890123e100L,
          "strtold long mantissa");
    long double tiny = std::strtold("1e-4950", nullptr);
    check(tiny > 0.0L && tiny < 1e-4900L, "strtold subnormal");
  }

  if (failures == 0) {
    out("cxxio: all ok\n");
    return 0;
  }
  std::printf("cxxio: FAILED (%d)\n", failures);
  return 1;
}
