# 0010 C 运行时：FreeBSD libc 增量嫁接

> 状态：**P0 / P1 / P2 / P5a 已实施并回归通过（2026-11-29）**；P3、P4、P5b–P5d
> 未实施，实施记录见第 10 节。验收：`node build.js test hello cstrtest
> cstdiotest cxxhello` 全绿（`cstdiotest` 覆盖 printf 期望表、stdio 流语义与
> qsort/strtol；`cxxhello` 覆盖 new/delete、`catch(...)`、类型匹配、按基类
> 引用捕获、`dynamic_cast`、`typeid`、虚函数分派）。
>
> 范围：用户态 C 运行时（`libsystem.so` 内的 C 部分），不含 C++ 运行时。
>
> 前置：`docs/architecture/MODULE-TREE.md`（用户态切分）、
> `userspace/libs/libsystem/libsystem.symbols`（现有导出面）。
>
> 结论一句话：**不整库移植 glibc/musl；从 FreeBSD `lib/libc` 取
> BSD-2-Clause 子集静态归档进现有 `libsystem.so`，系统交互层自己写。**

---

## 0. 结论

1. **来源固定为 FreeBSD `lib/libc`**（BSD-2-Clause，SPDX 头齐全），
   以 release tag 为单位 vendored 到 `third_party/freebsd/libc/`。
2. **不新增 `.so`**。C 层编成静态归档 `libforma_c_bsd.a`，链接进
   `libsystem.so`——产物仍是**唯一一个 cdylib**，dynlinker、TLS、符号查找零改动。
   这与 macOS 把 libc 并进 `libSystem.dylib`、QNX 的单一 `libc.so` 同构。
3. **公开头文件是我们自己的**（保持现有 Linux 语义的 ABI）；
   FreeBSD 头只在编译其源码时作为内部 `-isystem` 使用，不对外发布。
4. **系统交互层一律自写**：syscall 翻译、`stat` 合成、pthread、crt 胶水。
   FreeBSD 的 `sys/`、`libthr` 不引入。
5. 许可红线：只允许 BSD-2/BSD-3/ISC/MIT/Public-Domain；glibc 派生代码一律不进
   （Haiku 的 `libroot/posix/glibc/` 是反面教材）。
6. **C++ 运行时另立 `libc++.so`**：用 LLVM **libc++ + libc++abi**
   （Apache-2.0 WITH LLVM-exception），不用 GPL 系的 libstdc++；
   方案见第 11 节。

---

## 1. 为什么是 FreeBSD

| 候选 | 许可 | 与本系统 ABI 的摩擦 | 结论 |
|---|---|---|---|
| glibc | LGPL-2.1+ | 绑定 Linux 特性（IFUNC/VDSO/NSS），自带 ld.so | **排除**（许可 + 工作量） |
| musl 整库 | MIT | 要接管 `malloc`/`errno`/`_start`/TLS，且 shared 模式依赖自带 ld.so | **排除整库**（可作算法参考） |
| Apple Libc | APSL-2.0 | 与 FreeBSD 同源，但许可带弱 copyleft | 不取 |
| newlib/picolibc | BSD 系 | 为裸机设计，stdio 语义偏弱、ABI 自成一派 | 备选 |
| **FreeBSD libc** | **BSD-2-Clause** | 代码只依赖 POSIX 公共接口，系统面集中在 `sys/`（可弃） | **采用** |

关键事实：FormaOS 的公开 ABI 已经是 **Linux 语义**——
`O_CREAT=0x40`、`O_CLOEXEC=0x80000`、`PROT_READ=1`、`MAP_ANONYMOUS=0x20`、
errno 为 Linux 值、`getdents64` 输出 Linux dirent64 布局、`syscall` 指令走
`rax + rdi/rsi/rdx/r10/r8/r9`（`kernel/src/arch/idt_entry.rs:651`）。
FreeBSD 源码写的是**符号**（`O_CREAT`、`PROT_READ`）而不是数值，
换一套头文件即可编译，这正是“增量嫁接”可行的原因。

已核对的现有能力（见 `kernel/src/syscall/`、`userspace/libs/libsystem/`）：

- 已有：`read/write/open/close/lseek/mmap/munmap/brk/futex/clone/arch_prctl`,
  `pthread_*`、信号、`poll/select`、socket、`clock_gettime`、`getdents64`。
- 缺口：`stdio` 全族、`string.h`（除 `memcpy/memmove/memset/strnlen`）、
  `ctype`、`stdlib` 的 `qsort/strtol`、`sin/cos/sqrt`、`regex`、
  完整 `locale`、`strftime`。
- 语义差异（必须由我们消化，不交给 FreeBSD 代码）：
  `clone(entry, stack, fs_base)` 非 Linux 语义（`sys_proc.rs:541`）、
  内核只给 `abi::Statx`（POSIX `stat` 由 libsystem 合成）、
  内核 VFS 的 `O_*` 位与公开值不同（`vfs.rs:4`，翻译在 `sys_open`）。

---

## 2. 许可与来源管理

- **固定 tag**：`releng/14.2`（实施时以当时最新 RELEASE 为准），
  在 `third_party/freebsd/REVISION` 记录 tag + 导入日期。
- **白名单导入**：只取下列子树，逐文件保留 SPDX 头，不改版权行：
  - `lib/libc/string/`
  - `lib/libc/stdio/`
  - `lib/libc/stdlib/`
  - `lib/libc/locale/`（仅框架，数据后续）
  - `lib/libc/regex/`
  - `lib/libc/gen/`（按文件白名单，如 `glob.c`、`realpath.c`）
  - `lib/msun/src/`（P4）
- **明确不导入**：`lib/libc/sys/`（FreeBSD syscall 层）、`lib/libthr/`
  （依赖 umtx）、`lib/libc/nls/`、`rpc/`、`yp/`、`lib/libc/tests/`。
- **许可扫描**：`tools/license_scan.js` 对 `third_party/freebsd/libc/`
  逐文件检查 SPDX，出现白名单外的许可即失败；`THIRD_PARTY_NOTICES.md`
  增加 FreeBSD 条目。

---

## 3. 层模型与符号所有权（单一职责）

```
 zlib / sqlite / C 程序
          │  链接 libsystem.so（唯一入口）
          ▼
 ┌──────────────────────────────────────────────┐
 │ libsystem.so  (cdylib)                       │
 │  ├─ Rust 部分【owner】                        │
 │  │   syscall 封装、malloc/free、errno、        │
 │  │   pthread、FormaOS 私有 API（port/cap/fb）  │
 │  └─ libforma_c_bsd.a【grafted】               │
 │      stdio、string、ctype、stdlib、regex、msun │
 └──────────────────────────────────────────────┘
          │  int 0x80 / syscall
          ▼
        FormaOS 内核
```

硬性规则：

1. **每个符号只有一处定义**。`tools/libsystem_symbols.js` 增加检查：
   归档中每个已定义全局符号不得同时出现在 libsystem 的 Rust 定义里。
2. **外来代码不得直接发 syscall**，只允许调公开 POSIX 符号
   （`read/write/open/close/lseek/mmap`…），由 libsystem 统一翻译。
3. `errno` 单一来源：FreeBSD 的 `__error()` 用宏重定向到
   `__errno_location`；不引入第二份 errno 存储。
4. `malloc/free` 单一来源：FreeBSD stdio 链接 libsystem 的分配器，
   不引 dlmalloc/ptmalloc。
5. `FILE` 布局（`struct __sFILE`）自本方案起冻结为 **ABI v1**；
   新增字段只能追加到尾部并升版本号。

---

## 4. 兼容头与自写层

### 4.1 兼容头（`userspace/libs/libsystem/c/bsdcompat/`）

FreeBSD 源码依赖一批内部头，用最小实现补齐，不复制 FreeBSD 头文件：

| 头 | 内容 |
|---|---|
| `sys/cdefs.h` | `__FBSDID`（空）、`__unused`、`__restrict`、`__dead2`、`__pure2`、`__printflike`、`__BEGIN_DECLS/__END_DECLS`、`__predict_true/false` |
| `namespace.h` | `_open→open`、`_read→read`、`_write→write`、`_fstat→fstat` 等别名宏 |
| `libc_private.h` | `FLOCKFILE/FUNLOCKFILE`、`__sF` 声明 |
| `sys/_types.h` | `__off_t/__size_t/__time_t` 等 typedef（64 位） |
| `runetype.h` | `__ct_rune_t` 等最小定义（ctype 用） |

### 4.2 自写层（`userspace/libs/libsystem/c/`）

| 文件 | 职责 | 说明 |
|---|---|---|
| `forma_crt.c` | C 程序入口 | 读 `__FORMA_ARGC/__FORMA_ARGV`，调 `main`，`exit` 走 libsystem |
| `forma_stat.c` | `stat/lstat/fstat/fstatat` 合成 | 复用现有 Rust 实现，C 侧只做结构体桥接 |
| `forma_fcntl.c` | `open` 的 `O_*` 规范化 | 对外 Linux 值，入口处断言/转换，与 `sys_open` 对齐 |
| `forma_errno.c` | `__error()` → `__errno_location()` | 唯一 errno 出口 |
| `forma_misc.c` | `__assert`、`__stack_chk_fail`、`arc4random` 等 FreeBSD 期待但系统没有的符号 | 逐个显式实现，不用弱符号兜底 |

**pthread 不在本期引入**：沿用 libsystem 现有实现；FreeBSD `libthr`
基于 umtx，无法直接搬。stdio 的 `FLOCKFILE` 直接映射到现有
`pthread_mutex_*`。

---

## 5. 第一批导入清单与依赖

| 优先级 | FreeBSD 子树 | 取用内容 | 额外依赖 |
|---|---|---|---|
| P0 | `string/` | `memcmp/memchr/strlen/strcmp/strncmp/strcpy/strncpy/strcat/strncat/strchr/strrchr/strstr/strdup/strerror` | 无 |
| P0 | **自写** `c/src/forma_ctype.c` | `isalpha/isdigit/isspace/tolower/toupper`（C locale） | 无（FreeBSD 的 `isctype.c` 依赖 xlocale/rune 表，留给 P3） |
| P1 ✅ | **自写** `c/src/forma_{printf,float}.c` | `printf/vprintf/snprintf/vsnprintf/sprintf/puts/putchar/fwrite/fflush` + `FILE` 核心 | `write`、`malloc`（FreeBSD stdio 依赖 xlocale/gdtoa，见 10.3） |
| P2 ✅ | **自写** `c/src/forma_stdio.c` | `fopen/fclose/fread/fwrite/fseek/ftell/rewind/ungetc/getc/putc` | `open/read/write/lseek` |
| P2 ✅ | **自写** `c/src/forma_stdlib.c` | `qsort/bsearch/strtol/strtoul/strtoll/atoi/abs` | 无（`exit/getenv/malloc` 复用 Rust 侧） |
| P3 ✅ | `gen/`（白名单） | `glob/basename/dirname/fnmatch`（`realpath` 由 Rust 侧提供） | `stat` 桥接 |
| P3 ✅ | `regex/` | POSIX regex | `malloc` |
| P4 ✅ | `msun/src/` | `sin/cos/tan/sqrt/pow/fmod/...` | 无（纯 C） |

裁剪原则：printf 的定位参数（`%2$d`）保留；`xlocale` 只保留 C locale；
`%n` 保留（语义一致性优先，不做“安全阉割”）。

---

## 6. 构建集成

- 实施偏差：**不生成 `.a`**。`build.rs` 直接把每个 `.o` 通过
  `cargo:rustc-link-arg` 交给最终链接，省掉 `llvm-ar` 依赖；符号可见性
  由链接器决定（`libsystem_symbols.js` 仍然校验导出面）。
- `userspace/libs/libsystem/build.rs` 增加 C 编译步骤：
  ```
  clang --target=x86_64-unknown-none -fPIC -ffreestanding -fno-stack-protector \
        -fvisibility=hidden -O2 -nostdinc \
        -I c/bsdcompat -I c/include -I ../../../third_party/freebsd/libc \
        -c <files> -o <objs>
  llvm-ar rcs libforma_c_bsd.a <objs>
  ```
  然后 `cargo:rustc-link-search` + `cargo:rustc-link-lib=static=forma_c_bsd`。
- **可见性**：默认 `hidden`，只有公开 POSIX 符号显式
  `__attribute__((visibility("default")))`，防止 FreeBSD 内部符号漏出。
- **工具链**：`FORMA_CLANG` 覆盖，其次 `clang`/`clang-cl`（msys64 已装）。
  找不到编译器时**构建失败并给出明确提示**，不静默降级。
- `rerun-if-changed` 覆盖 `third_party/freebsd/libc/`、`c/bsdcompat/`、`c/include/`。
- `build.js` 复用 `windowsCompilerPath()` 把 clang 目录加进 `PATH`。

---

## 7. 里程碑与验收

| 阶段 | 内容 | 验收 |
|---|---|---|
| P0 | 骨架 + string + ctype | `userspace/tests/cstrtest`：C 符号结果与 Rust 逐项对照；`node build.js test` |
| P1 ✅ | printf 家族 | `cstdiotest`：返回值（含截断）、flags/宽度/精度、长度修饰、`%n`、`%f/%e/%g`、位置参数 |
| P2 ✅ | stdio 文件 + stdlib | `cstdiotest`：`/tmp` 读写往返、`fseek/ftell/rewind/ungetc/feof`、追加、errno；`qsort/bsearch/strtol` 溢出饱和 |
| P3 ✅ | glob/regex + C locale | `globtest`、`regextest` |
| P4 ✅ | msun | `mathtest` 对比已知值；`cxxhello` 顺带覆盖 long double ABI |

任何涉及动态链接/符号表的阶段，除单测外跑一轮
`node tools/soak.js`（AGENTS.md 的硬要求：单次通过不算过）。

---

## 8. 风险与对策

| 风险 | 对策 |
|---|---|
| `libsystem` 与归档符号重复（如 `strnlen`、`memcpy`） | 导入时**跳过**已由 Rust 提供的符号；CI 做交集检查 |
| FreeBSD 头把系统头带进来 | 编译只用 `-nostdinc` + 我们的 include 路径 |
| `FILE*` ABI 漂移 | `__sFILE` v1 冻结，字段只许尾部追加 |
| printf 与 glibc 行为差 | 保留 FreeBSD 原实现，用期望表锁定行为，不做“简化重写” |
| locale 数据膨胀 | 只做 C/POSIX locale，其他返回 `NULL` + `EINVAL` |
| `stat` 双份实现 | 只保留 libsystem 的 Rust 合成，C 侧桥接，不复制逻辑 |
| 许可污染 | 白名单目录 + `license_scan.js` |
| clang 成为新构建依赖 | 文档写明；CI/本地缺编译器时显式失败 |

---

## 9. 待拍板

| # | 决策 | 建议 |
|---|---|---|
| D1 | vendored tag | `releng/15.2`（实施时最新 RELEASE；已落地） |
| D2 | P3 是否本期做 regex/locale | 本期只做 C locale；regex 视消费方需求 |
| D3 | 数学库 | 用 `msun`（BSD、纯 C），不自写 |
| D4 | 允许 clang 进入构建链 | 必须允许，否则 C 源码路线不成立（已确认） |
| D5 | 公开头由谁提供 | 我们自己维护（与 libc crate 的 Linux 语义一致），FreeBSD 头仅内部 |
| D6 | C++ 运行时选型 | **libc++ + libc++abi**（Apache-2.0 WITH LLVM-exception）；libstdc++ 属 GPL 系，排除 |
| D7 | C++ 产物形态 | 独立 `libc++.so`（cdylib），不并进 libsystem（对齐 macOS `libc++.1.dylib`） |
| D8 | C++ 范围 | **完整 STL**：P5a–P5d 全做（容器/算法/iostream/filesystem/thread/regex/random/chrono），不只 ABI 运行时 |

---

## 10. 实施记录（P0，2026-11-29）

- 来源：`freebsd/freebsd-src` **`releng/15.2`**，`lib/libc/string` 37 个文件，
  逐文件哈希在 `third_party/freebsd/MANIFEST.sha256`。
- 工具：`tools/fetch_freebsd_libc.js`（`--check` 离线校验哈希与许可）。
- 许可分布：BSD-2/BSD-3 为主；`memrchr/strlcat/strlcpy/strndup` 为 ISC；
  `memchr/memmem/strchr/strchrnul/strstr` 是 FreeBSD 从 musl 引入的 MIT。
- `strlen` 不引入：libsystem 的 Rust 部分已定义（rustc 视为运行时符号），
  C 侧只把它登记进 `c/exports.txt` 导出。
- `ctype` 自写（`c/src/forma_ctype.c`），FreeBSD `isctype.c` 依赖
  xlocale/rune 表，留到 P3。
- 导出机制：cdylib 的 rustc 版本脚本默认隐藏非 Rust 符号，`build.rs` 按
  `c/exports.txt` 逐个 `--export-dynamic-symbol`。
- 回归：`userspace/tests/cstrtest` + `boot/test/cases/cstrtest.js`（92 项断言，
  2026-11-29 在 QEMU 通过）。

### 10.1 实施中发现的三个硬点（已解决，后续不要重踩）

1. **cdylib 版本脚本会吞掉 C 符号**：rustc 生成的版本脚本含 `local: *`，
   `--export-dynamic-symbol` 被压制，`--gc-sections` 再把 C 代码整段丢掉。
   解法：`build.rs` 额外生成一个 `{ global: ...; }` 版本脚本并用第二个
   `--version-script` 传入（lld 会合并）。见 `userspace/libs/libsystem/build.rs`。
2. **Rust 侧的 `strlen` 无法导出**：rustc 把 `strlen` 当运行时符号特殊处理，
   `#[no_mangle]` 定义也不会进 `.dynsym`。解法：删掉 Rust 实现，改用
   FreeBSD `string/strlen.c`（`strnlen` 仍由 Rust 提供）。
3. **C++ 主程序的 `main` 必须导出**：`libsystem.so` 的 `__std_trampoline`
   通过动态符号表调用 `main`。C/C++ 可执行文件链接时必须带
   `--export-dynamic --export-dynamic-symbol=main`。

### 10.2 P5a 实施记录（libc++abi）

- 来源：`llvm/llvm-project` **`llvmorg-21.1.8`**（与本机 clang 21.1.8 对齐），
  1719 个文件（P5a 时的范围：libc++ 头 + libc++abi 白名单 + libunwind 头 +
  demangle）；P5e 加入 `libcxx/src/experimental` 与 `pstl` 后清单为 2171 个，
  许可 Apache-2.0 WITH LLVM-exception。
- 工具：`tools/fetch_libcxx.js`（tree/contents API + raw 下载，可断点续跑）、
  `tools/build_libcxx.js`（clang++ 编译，rust-lld 链接）。
- libc++ 21 必需的两个生成头由我们提供：
  `userspace/libs/libcxx/include/{__config_site,__assertion_handler}`。
- 编译参数：`-std=c++20 -fPIC -fexceptions -frtti -nostdinc -nostdinc++`，
  另加 `-D_LIBCPP_ENABLE_CXX17_REMOVED_UNEXPECTED_FUNCTIONS=1`
  （cxa_handlers.h 仍引用 C++17 移除的 `std::unexpected_handler`）。
- 产物：`libc++.so`（导出 `_Z*` / `__cxa_*` / `__gxx_*`，366 个符号），
  测试程序 `cxxhello`（`new/delete`、`throw/catch`、跨基类捕获、
  `dynamic_cast`、`typeid`、虚函数）。
- `__cxa_demangle` 用上游真实实现（P1/P2 的 stdio 就绪后启用，见 10.3）。
- 为此补齐的 C 头：`errno.h`、`assert.h`、`stdarg.h`、`stdbool.h`、
  `math.h`、`time.h`、`pthread.h`、`sched.h`、`wchar.h`（mbstate_t）。
- 镜像接线：`libc++.so` → `/System/lib`，`cxxhello` → 测试程序；
  `build.js` 在 `packDisk()` 前调用 `tools/build_libcxx.js`。
  `cxxhello` 不属于 cargo 包，`build.js` 用 `NON_CARGO_PROGRAMS` 把它从
  `-p` 列表里排除，但保留在镜像 test_programs 中。
- **dynlinker 修正**：纯 `.tbss`（`PT_TLS.filesz == 0`）没有文件/内存镜像，
  按线程单独分配，允许 `p_vaddr` 落在最后一个 `PT_LOAD` 之外；此前
  `Image::from_dynamic` 一律要求 TLS 在 LOAD 内，导致 clang/lld 生成的
  `libc++.so` 被拒（`[dynlinker] image load failed: dynamic-metadata`）。
  现在只对 `.tdata`（`filesz > 0`）强制 `within_load`。
  见 `userspace/libs/dynlinker/src/types.rs`。
- 回归：`boot/test/cases/cxxhello.js`。
- **异常展开的两个必要条件**（排查时最费时的两个坑）：
  1. `libsystem.so` 必须自带 `.eh_frame`。`unwinding` 的 `save_context`
     把 libsystem 自身的返回地址作为**第一帧**，而 `panic=abort` 的 cdylib
     默认不生成展开表，第一步 `Frame::from_context` 就失败，
     `__gxx_personality_v0` 从未被调用，表现为 `throw` 直接 terminate、
     `_Unwind_Backtrace` 只回到 1 帧。修复：在
     `boot/image/image_config.json` 里 libsystem 动态项目的
     `RUSTFLAGS_APPEND` 加 `-Cforce-unwind-tables=yes`（`buildDynamicTests`
     不读全局 `DYNAMIC_BASE_RUSTFLAGS`，加错位置不生效）。
  2. 启用 `unwinding` 的 `dwarf-expr` feature：clang 的 CFI 会用到
     `DW_CFA_expression` / `DW_CFA_val_expression`，缺省配置下展开返回 FATAL。
- `cxxhello` 的 `typeid(*plain)` 一度在 `delete plain` 之后取值
  （use-after-free）：`operator delete` 会把 chunk 首字改写成空闲链表指针，
  vptr 变成 0，`[rax-8]` 取 typeinfo 时 SIGSEGV。运行时无问题，测试已改成
  先取 `typeid` 再 `delete`。

### 10.3 P1/P2 实施记录（stdio + stdlib，2026-11-29）

- **决定偏差（stdio 自写，不搬 FreeBSD）**：FreeBSD 的
  `stdio/vfprintf.c` 依赖 xlocale（`__xlocale_global_locale`）、rune/mbstate、
  gdtoa（`__dtoa`/`__hdtoa` 约 4k 行）以及 `__sFILE` 内部
  （`__sfvwrite`/`fgetwc`/`__sflush` 等）。P3 之前不引入 locale/rune 数据表，
  强行搬会把半个 libc 拖进来，且无法用 `-nostdinc` 干净编译。
  因此 P1/P2 的 stdio 由 `c/src/forma_{stdio,printf,float}.c` 实现，
  行为用期望表锁定（§7 的验收标准不变）。
- `__sFILE` 布局 v1（`c/include/stdio.h`）：字段只许尾部追加。
  `_base` 是自维护的逻辑偏移，**不依赖 lseek**，所以在管道/TTY 上
  `ftell` 也返回累计字节数。
- 缓冲策略：`isatty` → 行缓冲，否则全缓冲；`stderr` 不缓冲；
  `setvbuf/setbuf` 支持 `_IOFBF/_IOLBF/_IONBF`。不做流级加锁
  （P1/P2 使用者是单线程工具；多线程写同一流与 C 标准一样未定义）。
- **退出刷新**：`exit()` 是唯一退出入口，Rust 侧 `exit()` 在 syscall 前
  调用 C 层 `__forma_stdio_exit()`（即 `fflush(NULL)`）。否则全缓冲的
  `printf` 在 `exit` 时会丢输出。
- printf 覆盖面：flags `- + space # 0`（`'` 忽略）、width/precision（含 `*`）、
  长度 `hh h l ll j z t L`、转换 `d i u o x X c s p n % f F e E g G a A m
  ls lc`、位置参数 `%N$`（与 `*` 混用不支持：把 spec 原样输出，可断言）。
  `%ls/%lc` 在 C locale 下按一字节一字符转换；`%m` 输出当前 errno 文本。
- 浮点：`forma_float.c` 做**精确十进制展开**（base-1e9 大整数；
  `e>=0` 用 `m<<e`，`e<0` 用 `m*5^-e` 配合点位置），按保留有效数字做
  **半偶舍入**；精度上限 512。`%a/%A` 从 IEEE 位模式直接生成十六进制
  形式（次正规、`0x0p+0`、`#` 强制小数点都已覆盖）。`%Lf/%Le/%Lg/%La`
  使用同一引擎的 80 位版本（大整数扩到 12600 位，见 §11.7）。
- stdlib：`qsort`（三数取中 + 小数组插入排序，栈深 O(log n)）、`bsearch`、
  `strtol/strtoul/strtoll/strtoull`（base 0 与 2..36、`0x` 前缀、
  ERANGE 饱和、endptr 严格按标准）、`atoi/atol/atoll`、`abs/labs/llabs`、
  `div/ldiv/lldiv`、`rand/srand`。
- 输入与位置（P5c 补齐）：`sscanf/vsscanf/scanf/fscanf/vscanf/vfscanf`
  支持 `%d i o u x c s [ f e g a n`、长度修饰、宽度、`*` 抑制与 `%[` 扫描集；
  `strtod/strtof/strtold` 改用 llvm-libc `__support/str_to_float.h` 做
  **正确舍入**（含 80 位 long double）；`fgetpos/fsetpos/fpos_t`、
  `tmpfile/tmpnam`、`getw/putw`、`strptime`、`timespec_get` 一并提供。
  宽 scanf（`wscanf/fwscanf/swscanf`）按 C11 语义写 `wchar_t*`。
- 导出：`c/exports.txt` 新增 58 项；`libsystem.symbols` 用
  `node tools/libsystem_symbols.js --write` 重新生成（构建会校验漂移）。
- 回归：`userspace/tests/cstdiotest` + `boot/test/cases/cstdiotest.js`：
  printf 期望表（flags/宽度/精度/长度/位置参数/`%n`/截断返回值/浮点舍入）、
  `/tmp` 文件读写往返、`fseek/ftell/rewind/ungetc/feof/fgets`、追加模式、
  打开缺失文件的 errno、`qsort/bsearch/strtol` 溢出饱和。
- 实施中修掉的真问题（都已进期望表）：
  1. `%.0d` 在值为 0 时仍输出 `"0"`（消零逻辑漏了 `d/i` 分支，只有
     `u/o/x/X` 有）；
  2. `__forma_dtoa` 里 `pos = emit_fixed(...)` 覆盖了符号长度，`%f` 打
     `-0.0` 少输出一位（`-0.00000`）；改成 `pos += ...`；
  3. `freopen` 把同一个流重复登记进 `open_streams`，后面 `fflush(NULL)`
     会二次刷新并留下悬垂指针；`register_stream` 改为幂等。
- 测试侧教训：`b"..."` 是**不带 NUL** 的字节串，当 `%s` 实参会让
  printf 一路读到相邻 rodata（现象是"输出串里混进了下一条断言的标签"）。
  C 字符串实参一律用 `c"..."`。
- 浮点交叉验证：`forma_float.c` 只依赖 `stddef/stdint/string`，可以拿
  宿主 gcc 直接编，与宿主 `snprintf` 对比 30 个值 × 8 种精度 ×
  `%f/%e/%g/%#g`，0 处不一致（含次正规数、`DBL_MAX`、`-0.0`、半偶舍入）。
- 导出清单的一个坑：`libsystem.symbols` 必须用 **build.js 处理过**的
  `libsystem.so` 生成（`post_build.export_symbols` 会把 `libsystem_memcpy`
  这类名字改回 `memcpy`）。若用独立 `cargo build` 的产物生成，清单里会写进
  `libsystem_memcpy` 那套名字，下一次 build.js 构建立刻报
  "symbol manifest drift"（missing/extra 正好是这 12 个符号）。
- **`__cxa_demangle` 已换成真实实现**（`third_party/llvm/libcxxabi/src/
  cxa_demangle.cpp`，原先因依赖 `<cstdio>` 被 SKIP）。启用时踩到一个坑：
  libc++ 的 `<cstdio>` 会把 C 的 `remove` 引入 `std`（`using ::remove`），
  而 `<algorithm>`/`<vector>` 里的 `std::remove` 是它的**重载**；如果 C 侧
  `<stdio.h>` 没有声明 `remove`，这个 using 变成"未解析"，随后
  `std::remove` 的定义就报 "conflicts with target of using declaration"。
  因此 stdio 层补了 `remove`（`unlink`，目录则 `rmdir`）与 `rename` 声明。
  `cxxhello` 增加断言：`_Z3foov` → `foo()`（内部走 snprintf/malloc/free）。
  另外 **`stdin/stdout/stderr` 必须导出**：它们是数据符号，libc++ 的
  `<cstdio>` 会直接引用，漏了会在加载期报
  `dynlinker: relocation: symbol unresolved: stderr`（cdylib 版本脚本默认
  把它们设为 local）。

---

### 10.4 P3/P4 实施记录（glob/regex/C locale + msun，2026-11-29）

P3 与 P4 同批完成，验收 `globtest`/`regextest`/`mathtest` 三个用例
（连同 `hello`/`cstrtest`/`cstdiotest`/`cxxhello` 共 7 个一次通过）。

**取用范围**（`tools/fetch_freebsd_libc.js` 白名单，共 196 个文件）：

| 子树 | 文件 | 说明 |
|---|---|---|
| `libc/string` | 39 个 | P0 已有，本次仅补 `bzero` 语义（见下） |
| `libc/gen` | `basename/dirname/fnmatch/glob/ldexp` | `ldexp` 只是 `#define scalbn ldexp` + include |
| `libc/regex` | `regcomp/regexec/regerror/regfree` + `engine.c` | `engine.c` 被 `regexec.c` include，不单独编译 |
| `libc/include` + `libc/amd64` | `fpmath.h` + `_fpmath.h` | IEEE 位视图；上游就是放在 libc 目录而不是 msun |
| `msun/src` | double/float 主体 | 三角函数、指数、erf/gamma、取整、fenv 相关 |
| `msun/bsdsrc` | `b_tgamma.c`（+ 被 include 的 `b_exp.c`/`b_log.c`） | double `tgamma` 只有这一份实现 |

**许可证**：除 BSD-2/3、ISC、MIT 外，fdlibm 系用 SunPro 宽松声明
（`Permission to use, copy, modify, and distribute this software is freely
granted, provided that this notice is preserved.`）。工具按**正文**校验，
不按文件名猜。三个"模板实例"文件（`s_lrintf.c`、`s_llrint.c`、
`s_lroundf.c` 等 8 行 `#define type ... #include "s_lrint.c"`）自身没有版权头，
在 `LICENSES` 表里登记 `INHERIT:<实现文件>`，且要求继承目标也在白名单里。
`lib/msun/bsdsrc/mathimpl.h` 是 **BSD-4-Clause（含广告条款）**，因此**不取**，
改为在 `c/bsdcompat/mathimpl.h` 里独立写出等价接口
（`struct Double` / `__exp__D` / `__log__D` / `TRUNC`）。

**与 Rust 侧的去重（单一职责）**：
- 原先 `impl_x86_64.rs` 里给 uutils 用的 `exp/log/log2/log10/exp2/pow`
  是几项泰勒展开的**近似占位**（`log10(1000)` 误差 4e-6），P4 起删除，
  改由 msun 的 `e_exp.c`/`e_log.c`/`e_log2.c`/`e_log10.c`/`e_pow.c`/
  `s_exp2.c` 提供，并在 `exports.txt` 登记同样 6 个名字。
- `floor/ceil/trunc/round/truncf` 仍由 Rust/libm crate 提供（`post_build`
  改名导出）；msun 对应的 `s_*.c` 不取，避免 duplicate symbol。
- `truncf` 的坑：`libm` crate 在 libsystem 里已有一份 **hidden 全局**
  `truncf`（LLVM 的 trunc 调用会落上去），既不能再定义（duplicate），
  也无法用版本脚本提升为导出。它由 `image_config.json` 的
  `libsystem_truncf → truncf` 改名导出。

**适配点（后续维护者会踩的）**：
1. `__strong_reference` 与 `__weak_reference` 在 `c/include/sys/cdefs.h`
   里用 `.equ` 实现；但**上游大量弱别名带 `#if LDBL_MANT_DIG == 53`
   守卫**，x86 的 long double 是 64 位尾数，所以 amd64 上
   `acosl/sinl/...` 根本没有弱别名。
2. 因此 §10 的设计决定兑现为：**P4 只移植 double + float**；long double
   由 `c/src/forma_ldouble.c` 提供经 double 中转的实现（`expl/logl/powl/
   exp2l/log2l/log10l/tgammal/…`）。明确限制：结果精度等价于 double，
   超出 double 范围会得到 inf。上游 `s_fabsl/s_ceill/s_floorl/s_truncl/
   s_roundl/s_lrintl/s_scalblnl/s_fdim/s_nearbyint` 是真正的通用 C，
   已直接取用，**不要**在 `forma_ldouble.c` 里重复定义
   （`fdiml/nearbyintl/scalblnl` 是强定义，重复会 duplicate symbol）。
3. `rint/rintf` 不用 `s_rint.c`：那是"魔术数 2^52"实现，只对就近舍入
   成立。amd64 上游用 i387 `frndint`，这里在 `c/src/forma_rint.c` 用内联
   汇编等价实现，`fesetround` 改 x87 CW 后行为才正确。
4. `fenv` 的异常标志必须同时读 **x87 状态字**（bit0..5）与 **MXCSR**
   （bit7..12）。`lrint/lround` 依赖硬件在整数转换溢出时置 FE_INVALID；
   只做软件计数会让溢出静默变成 `LONG_MIN`。
5. `struct stat` 的 `nlink_t` 必须是 `unsigned long`（与 libc crate 的
   `c_ulong`、glibc x86_64 一致）。曾写成 `unsigned short`，导致 `st_mode`
   错位、`S_ISDIR()` 恒假——`glob` 的 `GLOB_MARK` 就靠它追加 `/`。
6. `glob`/`regcomp` 需要的 xlocale/collate 面由
   `c/bsdcompat/collate.h` + `c/src/forma_locale.c` 提供：C locale 的
   "没有排序表"（`__collate_load_error = 1`）、`[[.x.]]`/`[[=x=]]` 无定义、
   `mbrtowc` 一字节一字符，`_CurrentRuneLocale->__encoding` 在
   `MB_CUR_MAX == 1` 时短路不求值。
7. `b_tgamma.c` 的负半轴反射调用 C23 的 `sinpi/cospi`，已一并取用上游
   `s_sinpi.c`/`s_cospi.c`；`e_scalb.c` 依赖 BSD 的 `finite()`，
   已取 `s_finite.c`/`s_finitef.c` 并在 `math.h` 给出函数声明。
8. `glob.c` 无条件 `#include "block_abi.h"`（Blocks 错误回调）。
   无 `-fblocks` 时用结构体形式调用，本仓库只在 `GLOB_ERR_BLOCK`
   （`glob_b`）路径才会走到；`glob_b` 不作为公开符号导出。
9. Windows 下 clang 用相对路径 + 反斜杠时，**源文件同目录的 quoted
   include 会失效**，所以 `build.rs` 显式 `-isystem` 了
   `libc/gen`、`libc/regex`、`libc/include`、`libc/amd64`、`msun/src`、
   `msun/bsdsrc`。
10. `regex/engine.c`、`msun/bsdsrc/b_exp.c`、`b_log.c` 都**不是独立编译
    单元**（被 `regexec.c`/`b_tgamma.c` include），必须在 build.rs 的
    `SKIP_SOURCES` 里排除，否则会报 `unknown type name 'regmatch_t'` /
    `call to undeclared function 'copysign'`。
11. `signgam`（lgamma 的符号输出）与 `bzero` 在上游对应文件里没有版权头，
    由 `c/src/forma_globals.c` 直接给出等价实现（`bzero` = `memset`，
    `signgam = 0`）。
12. `k_exp.c`/`k_expf.c`（cosh/sinh 的大参数路径）需要 `<complex.h>`，
    新增了 `c/include/complex.h`（`creal/cimag/conj/CMPLX` 走 clang 内建）。

**导出面**：`c/exports.txt` 新增约 200 项（P3 路径/正则/locale 40 项，
libm double/float/long double 约 150 项，fenv 11 项）。`libsystem.symbols`
重新生成后 `.dynsym` 727 → 951 项。`fenv` 的 11 个入口与
`wctype/mbrtowc/strcoll/reallocarray/getlogin` 等也一并导出。

**已知限制（明确记录，不是隐藏缺陷）**：
- long double 全部数学函数（除上游通用 C 的取整族）是 double 中转，
  不提供 80 位精度；`exp(2000.0L)`、`pow(2.0L, 20000.0L)` 会得 inf。
- `printf` 仍不支持 `%a/%A`、`%m`、宽字符格式。
- `fenv` 只实现 x86_64（x87 + MXCSR），没有 soft-float 版本。
- 未提供：`scanf` 家族、`strtod`、`tmpfile`、locale 数据（只有 C locale）。
- `s_sinpi.c`/`s_cospi.c` 及 `gamma`/`significand`/`scalb` 等历史 BSD
  接口虽已导出，但没有专门的回归用例覆盖。

**回归覆盖**：
- `globtest`：`glob` 的 `?/[abc]/[!a]/GLOB_MARK/GLOB_NOCHECK/NOMATCH`、
  `fnmatch` 的 PATHNAME/PERIOD/CASEFOLD/转义、`basename/dirname` 边界
  （`/`、`//`、尾斜杠）、`wctype/mbrtowc/wcrtomb/strcoll`、
  `reallocarray` 扩容与溢出、`getlogin()==NULL`。
- `regextest`：ERE/BRE、分组捕获、交替的**左最长**语义、`[[:digit:]]`、
  锚点、`REG_ICASE/NOSUB/NEWLINE/STARTEND`、`REG_EBRACK` 错误码与
  `regerror` 文案/截断。
- `mathtest`：三角/指数/erf/gamma/取整/`nextafter`/`fma` 精确抵消、
  `FE_UPWARD/DOWNWARD/TOWARDZERO` 下 `rint` 的真实行为、异常标志 sticky。

---

## 11. C++ 运行时：libc++ / libc++abi

### 11.1 选型

| 候选 | 许可 | 结论 |
|---|---|---|
| LLVM libc++ + libc++abi | Apache-2.0 WITH LLVM-exception | **采用**（可闭源链接、无 copyleft） |
| GNU libstdc++ | GPLv3 + GCC Runtime Library Exception | **排除**（GPL 系） |
| EASTL / 自研 | BSD / 自有 | 只覆盖子集，不能替代标准库 |

### 11.2 形态

- 独立 cdylib **`libc++.so`**（`std::__1` 命名空间），不并进 `libsystem.so`：
  与 macOS 的 `libc++.1.dylib` 一致；避免 libsystem 体积膨胀，也让
  “有 C++ 程序才加载”成立。
- `libc++abi` 并入同一个 `libc++.so`（`operator new/delete`、`__cxa_*`、
  typeinfo、异常捕获），不再单独产出第二个 DSO。
- C++ 程序 `DT_NEEDED: libc++.so`，由现有 dynlinker 加载。

### 11.3 依赖对照（按现有 libsystem 实测）

| libc++ 需要 | 现状 |
|---|---|
| Itanium 展开：`_Unwind_RaiseException/Resume/...`、`__register_frame*` | ✔ libsystem 已导出（`unwinding` crate） |
| `__cxa_atexit` / `__cxa_finalize` / `__cxa_thread_atexit_impl` | ✔ 已导出 |
| TLS（`thread_local`） | ✔ `arch_prctl(SET_FS)` + 每线程 FS base |
| `pthread_*`（`std::thread`/`mutex`/`once`） | ✔ 已导出（clone 语义已适配） |
| `malloc/free`、`operator new/delete` | ✔（new/delete 由 libc++abi 提供，底层走 libsystem 分配器） |
| `clock_gettime` / `nanosleep`（`<chrono>`） | ✔ |
| `getentropy`（`<random>`） | ✔ |
| `stat`/`readdir`/`rename`（`<filesystem>`） | ✔（`struct stat` 由 libsystem 合成） |
| `stdio`（`<iostream>`/`<cstdio>`） | ✔ P1/P2 已提供（自写 stdio，见 10.3） |
| `locale`（`<locale>`/`<iomanip>`） | ✔ C 与 C.UTF-8（`_LIBCPP_HAS_LOCALIZATION=1`；Unicode 分类表见 §11.7） |
| `math`（`<cmath>`） | ✔ P4（msun） |

### 11.4 里程碑（已确认做完整 STL）

| 阶段 | 内容 | 验收 |
|---|---|---|
| P5a ✅ | libc++abi：`operator new/delete`、`__cxa_guard_*`、typeinfo、`throw/catch` | ✅ `cxxhello`：`new`/`delete`/异常/`typeid`/`dynamic_cast` 全通过 |
| P5b ✅ | libc++ 头 + 容器/算法/字符串（`<vector> <string> <map> <algorithm>`） | `cxxstltest`：容器/算法/optional/variant/function/memory |
| P5c ✅ | `<iostream>`（依赖 P2 stdio）+ `<filesystem>` + classic locale | `cxxiotest` |
| P5d ✅ | `<thread>` / `<mutex>` / `<atomic>` | `cxxtest` 多线程 |

### 11.5 构建要点

- 源码：`llvm/llvm-project` 的 `libcxx/` 与 `libcxxabi/`，版本必须与
  clang 同一 LLVM release。
- 目标配置：新写 `__config_site`（`_LIBCPP_ABI_NAMESPACE=__1`、
  `_LIBCPP_HAS_NO_WIDE_CHARACTERS=1`、P5a 阶段
  `_LIBCPP_HAS_NO_LOCALIZATION=1`），用
  `--target=x86_64-unknown-none -fPIC -frtti -fexceptions -nostdinc++`。
- 导出：版本脚本只放 `_Z*`、`__cxa_*`、`__gxx_*` 与 libc++abi 的 C 符号；
  `_Unwind_*` 由 libsystem 提供，本 DSO 只引用不重复定义。
- 异常跨 DSO：dynlinker 对每个镜像调用 `__register_frame_range(hdr, start, end)`
  注册 `.eh_frame_hdr`；已实测打通（见 10.2 的两个必要条件）。
- 禁止把 libc++ 静态链进每个程序（体积 + 重复 RTTI/exception 注册）。

### 11.6 风险

| 风险 | 对策 |
|---|---|
| 异常跨 DSO 不展开 | ✅ 已验证：libsystem 需 `-Cforce-unwind-tables=yes`，且 `unwinding` 需 `dwarf-expr` |
| libc++ 与 clang 版本错配 | 两者锁同一 LLVM release |
| `std::filesystem` 语义差异 | 先只实现 `exists/status/directory_iterator` 子集，其余 `error_code` |
| locale 依赖过深 | P5 只支持 classic/UTF-8 C locale，`std::locale("")` 返回 classic |
| `<iostream>` 拖入 stdio | 放到 P5c，等 P2 的 `FILE` 稳定后 |

### 11.7 P5b/P5c/P5d 实施记录（2026-11-29）

P5 剩余三个阶段一次做完，验收 `cxxstltest`、`cxxiotest`、`cxxtest`
（与既有 7 个用例一起 10/10 通过）。

**libc++ 从"只有 ABI"扩到"完整实现"**：
- `tools/fetch_libcxx.js` 增加 `libcxx/src/**`（实现 .cpp/.h、`src/include/ryu`
  的 9 个头、`src/support/runtime/*.ipp`）与 llvm-libc 的
  `src/__support/**` + `hdr/**` 依赖，共 2000+ 文件；三个只有 1-2 行的
  初始化声明头（`chrono_system_time_init.h` 等）无 SPDX，按 NOSPDX 登记。
- `tools/build_libcxx.js` 把 `libcxx/src/*.cpp` + `filesystem/` + `ryu/`
  一并编进 `libc++.so`；`charconv.cpp` 的浮点路径通过
  `userspace/libs/libcxx/libc-shim`（补构建期生成的
  `float16/stdfix/float128` 头）接上 llvm-libc 的 `__support`。
  只跳过 `new.cpp`（operator new/delete 由 libc++abi 提供）。
- 编译宏：`-std=c++23`（`std::expected`/`<print>` 需要）、
  `-D_LIBCPP_BUILDING_LIBRARY`、`-DLIBCXX_BUILDING_LIBCXXABI`、
  `-D_LIBCPP_PSTL_BACKEND_SERIAL`（无并行后端）、
  `-D_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE`（目标平台不在 libc++ 的 rune 表
  分支里，用自带 ctype 位表）。
- `userspace/libs/libcxx/include/__config_site` 打开
  `_LIBCPP_HAS_LOCALIZATION` 与 `_LIBCPP_HAS_WIDE_CHARACTERS`；时区库仍关
  （没有 tzdata）。

**C 运行时为 P5c 补的面**（都只有 C locale 语义）：
- 宽字符 `c/src/forma_wchar.c`：`wcs*`/`wmem*`、`mbsrtowcs`/`wcsrtombs`/
  `mbsnrtowcs`/`wcsnrtombs`、`mbrlen`/`btowc`/`wctob`、`wcstol` 家族、
  `wcwidth`；`forma_wstdio.c` 给出 `fwide/fgetwc/fputwc/getwc/putwc/
  ungetwc/fgetws/fputws/{v,}fwprintf/{v,}swprintf`。
- `<locale.h>`/`<langinfo.h>`：`setlocale`（接受 NULL/`""`/`"C"`/`"POSIX"`/
  `C.UTF-8`/任意 `*.UTF-8`）、
  `localeconv`、`newlocale/duplocale/freelocale/uselocale`、
  `nl_langinfo`（月份/星期/格式串）；`forma_xlocale.c` 提供 libc++ 需要的
  全部 `*_l` 变体（忽略 locale 参数）。原先 Rust 侧的 `setlocale`/
  `nl_langinfo` 桩已删除——同一 API 只保留一份实现。
- `msun` 之外，`strtod/strtof/strtold` 的正确舍入后端复用
  **llvm-libc** 的 `src/__support/str_to_float.h`（Apache-2.0 WITH
  LLVM-exception，与 `<charconv>` 同一份实现）：`forma_strto_float.cpp`
  用 C++17（`-fno-exceptions -fno-rtti -nostdinc++`）编进 libsystem，
  `forma_strtod.c` 只做 C ABI 适配。x86 80 位 long double 也是正确舍入。
- `strftime/wcsftime/strptime/timespec_get`（`forma_time.c`）：C locale
  英文名，支持 `%a%A bB cC dD eF gG hH I j mM n p r R S s tT uU V wW xX yY zZ %%`。
- `forma_scanf.c`：`sscanf/vsscanf/scanf/fscanf/vscanf/vfscanf`，
  `%d i o u x c s [ f e g a n` + 长度修饰 + 宽度 + `*` 抑制；数值 token
  按宽度收集后由 strto* 消费，剩余字节回退给流（可 seek 的流用相对
  `fseeko`，保证 `%d` 后紧跟 `fgetc` 能读到分隔符）。
- `forma_wscanf.c`：`wscanf/fwscanf/swscanf`（C11 宽语义：`%s/%c/%[`
  写 `wchar_t*`，数值走 `wcstol`/`wcstod` 家族）。
- 宽格式化 `forma_wstdio.c` 改为**逐转换**实现：`%ls/%lc` 在宽输出里
  直接按宽字符写（不再先转 UTF-8 再按字节回宽），`%s` 按当前 locale
  解码多字节；宽度/精度按宽字符数计算。位置参数仍退回整体窄化。
- `gettimeofday/futimes`、`<sys/time.h>`、`<sys/statvfs.h>`、`<sys/time.h>`；
  `struct stat` 增加 glibc 风格 `st_atim/st_mtim/st_ctim`（与
  `st_atime + st_atime_nsec` 是同一块内存的 union 视图）。
- `libsystem` 导出 `__divti3/__modti3`（libc++ 的 `<charconv>`/`<filesystem>`
  用 `__int128` 时会引用；实现取绝对值后转调已有的
  `__udivti3/__umodti3`，不复制长除法）；同时补内部的 `__udivti3/__umodti3`
  定义，供同一 DSO 内的 C++（str_to_float）解析。
- `<stdint.h>` 补全 `INT*_C/UINT*_C`、`SIZE_MAX`、`PTRDIFF_*`、
  `WCHAR_*`；`<unistd.h>` 补 `_POSIX_*` 能力宏与 `_SC_*`（libc++ 的
  chrono/thread 靠它们选择 clock_gettime 与 `hardware_concurrency`）。

**底层能力（2026-11-30 补齐）**：

- **C.UTF-8 locale**：`setlocale`/`newlocale` 接受 `C`、`POSIX`、`C.UTF-8`、
  任意 `*.UTF-8`/`*.utf8`；`MB_CUR_MAX` 变成运行时函数
  （`__formaos_mb_cur_max`，导出给用户程序），`mbrtowc/wcrtomb/
  mbsrtowcs/wcsrtombs/mbsnrtowcs/wcsnrtombs` 支持真正的 UTF-8 编解码
  （拒绝 overlong、surrogate、>U+10FFFF），`btowc/wctob/mbtowc/wctomb`
  随之切换。
- **Unicode 分类/大小写/宽度**：`tools/gen_unicode_tables.py` 从 CPython 的
  `unicodedata`（Unicode 16.0）生成 `c/src/forma_unicode_tables.h`
  （约 168 KB 源码），`isw*`/`tow*`/`wcwidth` 在 C.UTF-8 下使用这些表；
  C locale 仍保持 ASCII/字节语义。`<regex>` 的 `[[:alpha:]]` 等类因此
  覆盖 Unicode（`regextest` 已验证「中」「[[:alpha:]]+」）。
- **时区（tz.rs）**：`TZ` 支持两类规范——POSIX 规则
  （`EST5EDT,M3.2.0,M11.1.0`，含 `Jn`/`n`/`Mm.w.d` 与 `/time`）和
  IANA 名字/路径（读 `/System/share/zoneinfo/<name>` 的 TZif v1/v2/v3，
  解析 transitions/types/abbreviations 与尾部规则）。没有 zoneinfo 文件时
  退回内置固定偏移表。`localtime_r`/`mktime` 按时段计算 DST 与缩写，
  `tzset()` 重新读取。
- **镜像内的时区数据**：`assets/zoneinfo/` 是 IANA tzdata 2026b：
  598 个规范 TZif 文件（约 340 KiB）、文本源 `tzdata.zi` 与
  `leap-seconds.list`（均为公有领域），由 `image_config.json` 的
  `data_dirs` 装到 `/System/share/zoneinfo`（`mk_redoxfs_disk.js` 新增的
  目录级复制；跳过符号链接）。`cstdiotest` 已用 `Asia/Shanghai` 与
  `America/New_York`（夏季 EDT）验证 TZif 路径。
- **完整 libc++ 的 `<chrono>` 时区库**：编译上游 `libcxx/src/experimental`
  （`time_zone.cpp`/`tzdb.cpp`/`tzdb_list.cpp`/`chrono_exception.cpp`），
  并在 `__config_site` 打开 `_LIBCPP_ENABLE_EXPERIMENTAL` 与
  `_LIBCPP_HAS_TIME_ZONE_DATABASE`。`get_tzdb()` 解析
  `/System/share/zoneinfo/tzdata.zi`（zone/link/rule + 版本行），
  `leap-seconds.list` 提供闰秒；`locate_zone`/`zoned_time`/
  `current_zone` 全部可用。上游 `__libcpp_tzdb_directory()` 是 weak 定义、
  只对 `__linux__` 给路径，构建时对该单文件定义 `__linux__`；它返回的
  `/usr/share/zoneinfo` 由内核 VFS 具体映射到 `/System/share/zoneinfo`
  （`kernel/src/vfs/vfs_path.rs` 的 SYMLINKS，排在 `/usr → /System/usr`
  之前），不需要新建 `/System/usr` 目录。
- **long double 输出**：`forma_float.c` 的大整数引擎扩到 12600 位十进制，
  `__forma_ldtoa` 对 80 位尾数做**精确十进制展开 + 半偶舍入**；
  `%Lf/%Le/%Lg` 与 `%La`（16 个 nibble、`0x8p-3` 归一）不再降级为 double。
  `printf` 的浮点缓冲扩到 16 KB，`%.0Lf` 的 4932 位整数可完整输出。
- **宽格式化**：`%ls/%lc` 在宽输出里按宽字符写（不再先转 UTF-8 再按字节
  回宽），`%s` 按当前 locale 解码多字节；宽度/精度按宽字符数计算。
- **C 库修正（tzdb 暴露的两个真实缺陷）**：`tolower/toupper(EOF)` 现在
  原样返回 `EOF`（此前返回 `0xff`，使按 `tolower(get())` 判断输入结束的
  解析器在文件末尾报「unexpected input」）；`ungetc` 在缓冲区起点
  （`_pos == 0`）压回的字节现在会被 `fgetc`/`fread` 先取出，不再丢失。
- **POSIX 头/入口补全（为移植 zsh 等真实程序）**：新增
  `signal.h`、`termios.h`、`poll.h`、`setjmp.h`、`dlfcn.h`、
  `grp.h`、`utime.h` 与 `sys/{wait,resource,ioctl,select,mman,utsname,
  file,times}.h`；`setjmp/longjmp/sigsetjmp/siglongjmp` 用 x86_64 naked
  汇编实现（`forma_setjmp.c`，保存 rbx/rbp/r12-r15/rsp/rip 与可选信号
  掩码）。`sigsuspend` 是“换临时掩码 → 轮询 `sigsuspend_hit()` /
  10ms `nanosleep` → 恢复旧掩码”（见 §11.8，不依赖内核阻塞路径），
  `pause` 修正为返回 -1/EINTR；`forma_posix.c` 补
  `wait/wait3/getrusage/times/utime/ttyname/ppoll/psignal/strsignal/
  siginterrupt` 的薄层。`unistd.h` 补齐 `fork/exec*/pipe/dup*/
  setpgid/setsid/getgroups/chown/gethostname/fsync` 等声明。

**剩余限制（有意保留）**：
- `std::chrono` 的 `current_zone()` 依赖 `TZ`（以及 Linux 风格的
  `/etc/localtime`/`/etc/timezone`）；默认镜像把时区写在
  `/Config/system/timezone`，C 层 `localtime_r` 读它，C++ 层需设 `TZ`
  或直接 `locate_zone("Asia/Shanghai")`。
- 宽格式化的位置参数（`%N$`）仍退回整体窄化路径。
- `wscanf` 不支持 `%ls` 的窄字符指针语义扩展、`%p`；`printf` 不支持
  `%m` 以外的 GNU 扩展。
- `std::locale` 按 locale 名打开时只认本仓库提供的 14 个
  locale（见 §11.9）；未提供的名字返回 NULL。
- `strcoll`/`wcscoll` 使用 UCA(DUCET) root 权重（含 DUCET 自带的双码位
  contractions）+ sv/da/nb/es 的少量 tailoring；zh/ja/ko 的拼音/假名排序、
  以及 locale 自定义 contraction（如 cs 的 `ch`）尚未实现（按 root 权重）。


**回归覆盖**：
- `cxxstltest`：string（SSO/拼接/子串/内嵌 NUL）、vector/deque/list、
  map/set/unordered_*、array/bitset/tuple/pair、optional/variant/
  string_view、algorithm（sort/stable_sort/unique/lower_bound/rotate）、
  function、unique_ptr/shared_ptr、`std::to_string/stoi`、`std::complex`、
  `std::mt19937` + `uniform_int_distribution`、`std::regex`
  （search/match/replace/分组）、`<charconv>`（整数 / float / double
  的 to_chars+from_chars，含 invalid_argument 与 result_out_of_range）、
  `<format>`（占位符/精度/进制/对齐/string 实参）。
- `cxxiotest`：iostream 的进制/宽度/精度/scientific/boolalpha、
  istringstream 提取与 failbit、stringstream、fstream 读写、`<filesystem>`
  的 create_directory/exists/file_size/directory_iterator/rename/remove_all、
  `<chrono>` 的 system/steady clock、classic locale 的 numpunct、
  `std::wstring` + `std::wostringstream`、`strtold` 与编译器折叠的
  80 位常量逐位一致（0.1 / 1e400 / 23 位尾数 / 次正规）、
  `std::chrono` tzdb（版本/zone 数/link 别名/`Asia/Shanghai` 偏移与缩写/
  `zoned_time` 的 EST-EDT 切换与 local↔sys 往返/`current_zone` 读 `TZ`）。
- `cxxtest`：4 线程 atomic fetch_add、compare_exchange、mutex/lock_guard、
  condition_variable 等待/通知、promise/future、`std::async`、call_once、
  shared_mutex、hardware_concurrency（依赖 `<unistd.h>` 的 `_SC_*`）。

**cstdiotest 的 P5c 追加**：`%a/%A`（含 `0x0p+0`、次正规、`%#.0a`）、
`%m`、`%ls/%lc`、`sscanf`（长度/宽度/`*`/`%[`/`%n`/数值前缀回退）、
`fscanf` + `tmpfile` + `fgetpos/fsetpos`、`strptime`/`strftime` 往返、
`swscanf`/`swprintf`、`strtod` 位级断言（0.1、DBL_MAX、十六进制浮点、
溢出 ERANGE、2^53+1 偶数舍入）、C.UTF-8（中文 `mbrtowc/wcrtomb`、
`iswalpha`/`wcwidth`、`%ls`、非法 surrogate）、`TZ`（EST5EDT 冬/夏令时、
`UTC-8` 数字偏移）。
**regextest**：C.UTF-8 下的 UTF-8 字面量与 `[[:alpha:]]+`（Unicode 分类表）
**cxxiotest**：`%Lf/%Le/%Lg/%La` 的 80 位精确输出（1.5L、0.1L 二十位、
1e400L、`0x8p-3` 归一、4932 位整数）。

### 11.8 移植 zsh 5.9.2（2026-11-30）

目标：用真实的大型 C 程序（zsh，MIT 风格许可）验证 C 运行时/POSIX 层，
并提供可交互使用的 shell。

**原则：zsh 源码零改动。**

- `tools/fetch_zsh.js`：固定 `zsh-5.9.2`（sha256 校验）+ 生成
  `third_party/zsh/MANIFEST.sha256`。
- `tools/build_zsh.js`：
  - 复制到 `target/zsh/`，保留它自己的 `configure`/`make`；
  - `./configure --host=x86_64-unknown-none`（交叉模式）+ `CC` wrapper：
    编译用 `clang --target=x86_64-unknown-none -nostdinc -isystem <我们的头>`，
    链接直接调用 `rust-lld`（msys 的 clang 默认会拉 Cygwin PE linker）；
  - `--dynamic-linker /System/lib/dynlinker.so`；msys 会改写 argv 里的
    POSIX 路径，wrapper 用 `MSYS2_ARG_CONV_EXCL="/System"` 豁免；
  - PIE（`-pie -fPIC`）才能被 dynlinker 加载；
  - 产物 `target/zsh/Src/zsh`，镜像装到 `/System/bin/zsh`。
- `build.js`：`packDisk()` 前调用 `buildZsh()`；镜像缓存把
  `target/zsh/Src/zsh`、`target/zsh/chello`、`target/libsystem.patched.so`
  纳入新鲜度判定（此前 `target/` 被整体跳过，导致测到旧二进制）。

**为 zsh 补的底层能力（FormaOS 侧，不是改 zsh）**：

- libc：`setjmp/longjmp/sigsetjmp/siglongjmp`（x86_64 naked 汇编）、
  `signal/termios/poll/wait/resource/ioctl/select/mman/utsname/grp/utime/
  file/times/dlfcn` 头、`time/difftime/mktemp/wait/wait3/getrusage/times/
  utime/ttyname/ppoll/psignal/strsignal/siginterrupt`、
  内置 termcap（xterm-256color 表，`forma_termcap.c`）、`environ` 初始化。
- 内核：
  - `has_pending_unignored()` 不再无条件跳过 SIGCHLD：装了真实 handler 时
    按 POSIX 打断阻塞 syscall（默认 `SIG_DFL/IGN` 仍跳过）；
  - 新增 `SYS_SIGSUSPEND_HIT`（701）：内核在每次真实 handler 投递时置位；
    libc 的 `sigsuspend` 用“临时掩码 + `sigsuspend_hit()` 轮询 + 10ms
    `nanosleep`”实现 POSIX 语义（handler 先执行、返回 EINTR）。**不**在
    内核里阻塞等待——阻塞型 syscall 会被调度器从头重放，与 trap 出口的
    信号投递存在“handler 已消费 pending、重放再次睡死”的竞态（zsh 作业
    等待偶发挂住的根因）。
- libsystem 启动链：`_start → __std_trampoline` 现在把内核放在初始栈上的
  `envp` 写入导出的 `environ`（C 程序据此导入环境）。

**验证**：

- `chello`：`_start → main(argc, argv)`、`environ`、`fork`+
  `waitpid(WNOHANG|WUNTRACED|WCONTINUED)`、`wait3`、`SIGUSR1+sigsuspend`、
  `SIGCHLD+sigsuspend`、handler 内 `wait3` 循环、`/dev/null` 读端。
- `zsh`（非交互 `-c`）：echo/算术/`for`/数组/`whence`/外部命令
  （`sort < /Config/sudoers`）/管道（`sort | head`）/内置命令起头的管道
  + **SIGPIPE**（`for {1..5000} | head -1`）。
- `zsh_interactive`：交互式 ZLE 提示符（`formaos#`）、命令、`cd`/`pwd`、
  数组、`exit`。

**仍可改进**：

- `/dev/null` 的读端由 devmgr 的 null 伪设备提供（read 返回 EOF），
  `zsh -c 'sort < /dev/null'` 已验证 `NULL_RC=0`；devmgr 重启窗口内
  `open(O_RDONLY)` 可能短暂失败。
- **SIGPIPE**：写无读端管道时内核现在会投递 SIGPIPE（默认动作终止，
  `SIG_IGN` 时仅返回 `EPIPE`），shell 管道（`sort | head -2`）依赖它。
- zsh 的 `--disable-dynamic`（静态模块）；gdbm/pcre/cap 模块未编入
  （镜像暂无对应库）。
- 以“内置命令开头的多段管道 + SIGPIPE”（`for i in {1..5000}; do
  print $i; done | head -1`）已进入 `zsh` 回归并通过。

### 11.9 多 locale 支持（2026-11-30）

目标：从“只有 C/C.UTF-8”升级为可用的 POSIX locale 体系，同时保持
运行时数据可放进镜像、许可干净。

**三层实现**

1. **分类 locale 状态（P1）**：`setlocale` 按 `LC_ALL → LC_<cat> → LANG
   → "C"` 解析；`LC_ALL` 支持 `LC_TIME=de_DE.UTF-8;LC_NUMERIC=...` 复合串
   （`setlocale(LC_ALL,NULL)` 在分类不同时返回同样的复合串，可原样喂回）。
   不支持的 locale 名返回 NULL 且不改变当前状态。`newlocale`/`uselocale`/
   `duplocale`/`freelocale` 都操作真正的分类组合（`_l` 变体也按句柄取
   LC_TIME/LC_COLLATE/LC_NUMERIC，而不是一律退回全局）。
2. **镜像数据（P2）**：`assets/locale/<name>/{LC_CTYPE,LC_NUMERIC,
   LC_TIME,LC_MONETARY,LC_COLLATE}` → `/System/share/locale`（VFS 同时把
   `/usr/share/locale` 映射到这里）。当前 14 个 locale：en_US、en_GB、
   de_DE、fr_FR、es_ES、sv_SE、da_DK、nb_NO、ru_RU、pt_BR、ja_JP、
   zh_CN、zh_TW、ko_KR。`LC_CTYPE` 同时是“locale 是否存在”的探测文件；
   缺失时 `setlocale` 返回 NULL。镜像默认 `LANG=C.UTF-8`。
   `tools/gen_locale_data.js` 用 Node 内置 ICU(CLDR) 生成月份/星期/
   AM-PM/数字分隔符/货币符号，日期格式与 yes/no 表达式固定为 CLDR/POSIX
   的常用写法。
3. **排序（P3）**：`tools/fetch_uca.js` vendor Unicode 16.0.0 的 DUCET
   （`third_party/uca/allkeys.txt`，Unicode Terms of Use），
   `tools/gen_collation_tables.py` 生成主/次/三级权重表（~38k 码位、
   956 个双码位 contraction、45k 个 CE）与 4 个 tailors。`strcoll`/
   `wcscoll` 做三级比较，`strxfrm`/`wcsxfrm` 生成可 `strcmp`/`wcscmp`
   的键；C 与 C.UTF-8 保持字节/码位顺序（与 glibc 一致）。
   tailoring：sv_SE（å<ä<ö 在 z 后）、da_DK/nb_NO（æ<ø<å 在 z 后）、
   es_ES（ñ 作为 n 之后的独立字母）。实现方式是在生成器里把 root 主权重
   的插入点之后整体平移 + 少量码位的主权重覆盖，运行时只做一次断点重映射。

**其它接线**

- `strftime`/`strptime`/`wcsftime` 走当前 LC_TIME 数据（`%c/%x/%X/%r`
  递归展开 locale 格式；`wcsftime` 正确做 UTF-8 ↔ wchar 转换）。
- `printf` 的 `%f/%e/%g` 使用 LC_NUMERIC 的小数点；`strtod` 家族接受
  当前 locale 的单字节小数点（de/fr 的 `1,5`）。
- `localeconv()`/`nl_langinfo()` 从当前分类数据生成；新增
  `nl_langinfo_l()` 并登记到 `c/exports.txt`。
- 新增 `localetest` 回归：分类切换、环境解析、复合串往返、de/fr/ja/zh
  的月份与日期格式、printf/strtod 小数点、sv/da/es 排序、strxfrm 键序。

**已知限制**：见上面的“剩余限制”（zh/ja/ko 拼音/假名排序、contractions、
多字节小数点）。



