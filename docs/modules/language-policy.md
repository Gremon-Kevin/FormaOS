# 语言边界规范（Rust / C / C++）

> 版本：2026-12-02（v1）。适用于 FormaOS 全部图形栈、GPU 栈与相关用户态服务。
> 上位文档：`gui-design.md v4.2`、`gpu-feasibility.md`、`service-architecture.md`。
> 本文回答一个问题：**哪一层必须 Rust，哪一层可以用 C/C++，边界怎么切。**

---

## 0. 结论

**第一方代码全部 Rust；上游 C/C++ 只作叶子依赖，经统一 FFI 层隔离；内核零 C/C++。**

这不是折中，是唯一能同时成立的两件事：内核可控 + 生态可用。
「全 Rust」的真实含义是「放弃 Mesa / HarfBuzz / Qt / GTK，自研整个生态」，
代价 +21–38 人月且质量更低（见 §6）。

---

## 1. 判定原则

判定一个组件用什么语言，只看三个问题，按顺序：

1. **谁维护它？** 我们维护 → Rust；上游维护 → 跟随上游语言，不重写。
2. **它是否在内核态？** 是 → Rust，无例外。
3. **它是否在安全边界上（解析不可信输入、持有权限）？** 是 → Rust；
   若必须用 C，则该进程降权、沙箱化、且不允许它触碰权限判定。

> 语言纯洁性**不是**判定标准。把 C 库改写成 Rust 换来的不是安全，
> 是维护成本；除非该库在安全边界上，那时才值得。

---

## 2. 三条硬规则

| 规则 | 内容 | 违反的后果 |
|---|---|---|
| **R1 内核零 C** | 内核态不得链接任何 C/C++ 目标文件；FFI 只存在于用户态 | 内核 panic/allocator 不可控，直接否决合并 |
| **R2 C 只做叶子** | C/C++ 库不得调用我们的核心逻辑；只允许被我们调用，且只经 `forma-ffi` | 边界糊掉，错误码/所有权失控 |
| **R3 每个 C 依赖留痕** | 引入前必须写偏离记录：为何不用 Rust、替代成本、质量差异、license | 无记录不引入；评审直接拒 |

---

## 3. 组件裁决表

状态说明：**强制** = 必须 Rust，不接受替代；**首选** = Rust 优先，可降级但要留痕；
**跟随上游** = 用上游语言，不重写；**未决** = 需专项评估。

| # | 组件 | 裁决 | 语言 / 具体 | 若强制纯 Rust 的代价 |
|---|---|---|---|---|
| 1 | 内核显示端口、输入层 | 强制 | Rust（no_std） | —— |
| 2 | GPU KMD（自研） | 强制 | Rust | —— |
| 3 | `wire` 协议栈（port + cap） | 强制 | Rust；码表与编解码自研（常量表 + 手写 encode/decode），不依赖 C 协议库 | 自研 +2–4 人月，但省掉 fd 与 socket 依赖（v4.2） |
| 4 | `compd`（合成/输入/策略） | 强制 | Rust | —— |
| 5 | `sessiond` | 强制 | Rust | —— |
| 6 | `libwire`、`term` | 强制 | Rust | —— |
| 7 | `imed` 前端 | 强制 | Rust | —— |
| 8 | 输入法引擎 | 未决 | 候选：librime（C++）/ 自研 Rust | 自研 +6–12 人月，质量难达 Rime |
| 9 | 字体 shaping | 首选 | `rustybuzz`（Rust）；不达标再上 HarfBuzz（C++） | 需自研 OpenType 布局，基本不可行 |
| 10 | 字体 raster | 首选 | `swash`（Rust）；不达标再上 FreeType（C） | hinting 质量差距明显，CJK 尤其 |
| 11 | 着色器编译 | 首选 | `naga`（Rust）；glslang（C++）兜底 | glslang 功能更全，naga 覆盖需实测 |
| 12 | Vulkan UMD | 跟随上游 | **Mesa `anv`（C）**，必需 | 自研 +12–20 人月，且不如 anv 成熟 |
| 13 | Vulkan loader | 强制 | Rust 薄 loader（不用 libvulkan loader 的 C 实现） | —— |
| 14 | 协议代码生成 | 强制 | `wire` 码表由 Rust 常量表生成；`wlbridge` 内的 Wayland 协议层允许用 `wayland-rs`（**仅桥内**，不进 compd） | —— |
| 15 | 音频服务 | 强制（后续） | Rust 自研；不引入 PipeWire（C） | —— |
| 16 | 媒体解码 | 未决 | FFmpeg（C）vs 自研 Rust | 自研解码器不现实，倾向 FFmpeg + 隔离 |
| 17 | Qt / GTK / Krita / Blender | 跟随上游 | C/C++（上游项目），我们只做适配 | 无法改变，改语言 = 放弃生态 |

---

## 4. FFI 边界规范

所有 C/C++ 交互集中在 `forma-ffi` 一个 crate，**禁止其他 crate 直接 `extern "C"`**。

### 4.1 错误

- C 的 `errno` / `-1` / 自定义码，一律在 shim 内转 `Result<T, FfiError>`；
- 禁止把 errno 语义泄漏到第一方业务代码；
- shim 内统一 `errno = 0` 前置，调用后立即读取（避免被中间调用覆盖）。

### 4.2 所有权

- C 分配的内存用 C 的释放函数释放；Rust 侧用 `newtype + PhantomData + Drop`
  包裹，Drop 里调对应 `free`，**不允许**交给 Rust 全局 allocator 释放。
- 反向：传给 C 的 Rust 内存，必须 `Box::leak` 或显式约定生命周期，
  不允许 C 保存指针超过调用期（除非有文档化的 `destroy`）。
- 跨界结构体一律 `#[repr(C)]`；Rust `enum` 不跨界，用 `u32` 标签。
- 切片传递用 `(ptr, len)` 显式，禁止传 `&Vec`。

### 4.3 panic 与异常

- 每个 `extern "C"` 导出函数必须 `catch_unwind`，panic 转错误码，不让 unwind 穿边界；
- C++ 依赖编译时 `-fno-exceptions`（能做到就做）；做不到则在 shim 内 catch-all，
  **异常绝不跨边界**。

### 4.4 线程与全局状态

- C 库若不保证线程安全，shim 用 `Mutex` 包裹并文档化；或绑定到单线程 executor。
- C 库的全局初始化（如 FreeType `FT_Init_FreeType`）必须幂等，且在进程启动期完成，
  不允许在热路径懒初始化（避免竞态）。

### 4.5 日志与诊断

- C 库的日志回调重定向到 Forma 日志系统；不允许它直接写 stderr（GUI 会话下 stderr 无出口）。

---

## 5. 依赖与构建规则

| 类别 | 规则 |
|---|---|
| Rust crates | 只用 crates.io 官方源；**禁 vendor**（延续既有约束）；`cargo deny` 审 license 与 advisory |
| C/C++ 库 | 放 `third_party/<name>/`，源码构建（非系统库），固定版本 + 源码 hash；记录 license 与本地补丁 |
| 头文件隔离 | 第三方头文件只允许被 `forma-ffi` 的 `build.rs` / `bindgen` 引用；第一方 Rust 代码看不到 `*.h` |
| 二进制依赖 | 除 GPU 固件（另立规则）外，不允许提交预编译 `.a/.so`；必须能从源码重建 |
| 补丁 | 对上游 C 库的每处补丁单独记 `patches/<name>-<nn>.patch` + 理由，升级时逐条复核 |

---

## 6. 全 Rust 的真实价格（用于否决该方案）

| 项 | 增量 | 质量影响 |
|---|---|---|
| 自研 Vulkan UMD（替代 anv） | +12–20 人月 | 无 CTS 之外的成熟度，扩展覆盖差 |
| 字体 shaping/raster 自研（替代 HarfBuzz/FreeType） | +3–6 人月 | CJK 排版、hinting 明显退化 |
| 输入法引擎自研（替代 librime） | +6–12 人月 | 词库/算法积累差距大，可能不可行 |
| **合计** | **+21–38 人月** | 「创作可用」整体推迟 ≥1 年 |

结论：全 Rust 不是「更安全的版本」，是「另一个产品」，且更晚、更差。

---

## 7. 偏离记录模板

引入任何 C/C++ 依赖前，在 `docs/modules/ffi-deviations.md` 追加：

```
## <依赖名>（引入日期）
- 用途与调用点：
- 为何不用 Rust 替代：
- 替代方案的估工：
- 质量差异（可量化项：CTS 通过率 / 字形覆盖 / 性能）：
- 隔离方式（进程内 shim / 独立进程 / 沙箱）：
- license 与分发影响：
- 升级策略与补丁清单：
- 复核触发条件（何时重新评估）：
```

---

## 8. 审计（可自动化，不靠自觉）

| 检查 | 手段 | 失败处理 |
|---|---|---|
| 内核无 C | 内核 ELF 符号表不得出现非编译器内建的 C 符号；依赖树无 `*-sys` / `cc` | CI 阻断 |
| 第一方无裸 FFI | 除 `forma-ffi` 外，全仓 `extern "C"` 计数为 0 | CI 阻断 |
| 依赖来源 | `cargo metadata` 校验 source 只有 crates.io | CI 阻断 |
| 第三方可重建 | `third_party/` 每个目录有 `build.sh` + hash + license | 发布前检查 |
| 偏离记录完整 | 每个 `third_party` 条目在 `ffi-deviations.md` 有对应节 | 发布前检查 |

---

## 9. 未决

1. **输入法引擎**（#8）：librime 引入 vs 自研，需 H0 立项时定；
2. **媒体解码**（#16）：FFmpeg 引入的隔离方式（独立进程 + 沙箱 vs 进程内 shim），
   取决于解码器攻击面评估；
3. **naga 的 GLSL 覆盖度**：需实测 Blender / mpv 的着色器能否全部翻译，
   不达标则回退 glslang（C++，留痕）。
