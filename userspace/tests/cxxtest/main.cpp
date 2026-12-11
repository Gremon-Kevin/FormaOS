// cxxtest — P5d：<thread>/<mutex>/<atomic>/<condition_variable>/<future>/<shared_mutex>。
//
// 全通过打印 "cxxthread: all ok"；失败打印 "FAIL <name>"。
#include <atomic>
#include <cstdio>
#include <future>
#include <mutex>
#include <shared_mutex>
#include <thread>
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
  // ---- std::thread + atomic ----
  {
    std::atomic<int> counter{0};
    std::vector<std::thread> threads;
    for (int i = 0; i < 4; i++) {
      threads.emplace_back([&counter]() {
        for (int j = 0; j < 1000; j++)
          counter.fetch_add(1, std::memory_order_relaxed);
      });
    }
    for (auto &t : threads)
      t.join();
    check(counter.load() == 4000, "thread atomic fetch_add");

    std::atomic<int> seq{0};
    int expected = 0;
    bool swapped = seq.compare_exchange_strong(expected, 7);
    check(swapped && seq.load() == 7, "atomic compare_exchange");
  }

  // ---- mutex ----
  {
    std::mutex m;
    long value = 0;
    std::thread t1([&]() {
      for (int i = 0; i < 1000; i++) {
        std::lock_guard<std::mutex> lock(m);
        value++;
      }
    });
    std::thread t2([&]() {
      for (int i = 0; i < 1000; i++) {
        std::lock_guard<std::mutex> lock(m);
        value++;
      }
    });
    t1.join();
    t2.join();
    check(value == 2000, "mutex lock_guard");
  }

  // ---- condition_variable ----
  {
    std::mutex m;
    std::condition_variable cv;
    bool ready = false;
    int seen = 0;
    std::thread waiter([&]() {
      std::unique_lock<std::mutex> lock(m);
      cv.wait(lock, [&]() { return ready; });
      seen = 42;
    });
    {
      std::lock_guard<std::mutex> lock(m);
      ready = true;
    }
    cv.notify_one();
    waiter.join();
    check(seen == 42, "condition_variable wait/notify");
  }

  // ---- future / promise ----
  {
    std::promise<int> p;
    std::future<int> f = p.get_future();
    std::thread producer([&p]() { p.set_value(99); });
    check(f.get() == 99, "promise/future");
    producer.join();

    std::future<int> af = std::async(std::launch::async, []() { return 21 * 2; });
    check(af.get() == 42, "async/future");
  }

  // ---- call_once ----
  {
    static std::once_flag once;
    int calls = 0;
    auto body = [&]() { calls++; };
    std::thread a([&]() { std::call_once(once, body); });
    std::thread b([&]() { std::call_once(once, body); });
    a.join();
    b.join();
    check(calls == 1, "call_once");
  }

  // ---- shared_mutex ----
  {
    std::shared_mutex sm;
    int value = 0;
    {
      std::unique_lock<std::shared_mutex> w(sm);
      value = 5;
    }
    int read = 0;
    {
      std::shared_lock<std::shared_mutex> r(sm);
      read = value;
    }
    check(read == 5, "shared_mutex");
  }

  // ---- std::thread::hardware_concurrency ----
  {
    unsigned n = std::thread::hardware_concurrency();
    check(n >= 1, "hardware_concurrency");
  }

  if (failures == 0) {
    out("cxxthread: all ok\n");
    return 0;
  }
  std::printf("cxxthread: FAILED (%d)\n", failures);
  return 1;
}
