// build-runtime.rs — 统一运行库链接配置
//
// 被各用户态程序 build.rs 通过以下方式引用（集中化配置，避免 40 份重复）：
//   include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../build-runtime.rs"));
//
// 模型对标 macOS libSystem：所有 std 程序链接 libsystem.so（运行期库，
// 提供 errno/syscall 封装与补充符号）；libc crate 以 rlib 静态编入，
// 不存在独立的 libc.so。
// 路径默认以 CARGO_MANIFEST_DIR 上溯到 userspace 下的构建产物目录，
// 也支持环境变量覆盖：FORMA_SYSTEM_LIB_DIR / FORMA_DYNLIB_DIR。

/// 链接 libsystem.so（系统运行时库，含 syscall 封装与 posix 兼容层）
pub fn link_system() {
    let dir = std::env::var("FORMA_SYSTEM_LIB_DIR").unwrap_or_else(|_| {
        // 类目化后 crate 深度不一(libs/ 下一层,system|tests/ 下两层):
        // 逐级向上找 libsystem 的 target deps(兼容 libs/libsystem 布局)
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut dir = String::new();
        let mut cur = manifest.to_path_buf();
        for _ in 0..6 {
            let base = cur.join("libsystem");
            let cand = base
                .join("target/x86_64-forma-dynamic/release/deps");
            if cand.is_dir() {
                dir = cand.to_string_lossy().into_owned();
                break;
            }
            let cand = cur
                .join("libs/libsystem/target/x86_64-forma-dynamic/release/deps");
            if cand.is_dir() {
                dir = cand.to_string_lossy().into_owned();
                break;
            }
            cur = match cur.parent() {
                Some(p) => p.to_path_buf(),
                None => break,
            };
        }
        dir
    });
    // 干净构建 + workspace 并行时,依赖 crate 的 build.rs 可能先于
    // libsystem 产出运行——空 -L 报"empty search path"难排查,这里
    // 给出明确指引(重跑一次构建即可,首轮 libsystem 会先建成)。
    if dir.is_empty() || !std::path::Path::new(&dir).is_dir() {
        panic!(
            "link_system: libsystem target deps not found at {:?} — \
             build libsystem first (rerun build.js; first run after a clean \
             may need a second pass)",
            dir
        );
    }
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=system");
    println!("cargo:rerun-if-env-changed=FORMA_SYSTEM_LIB_DIR");
}

/// 保留为空函数：Forma 无独立 libc.so。libc crate 是 rlib-only（静态编入
/// 程序），共享符号由 libsystem.so 提供；rustc 在 gnu 环境自动加的 `-lc`
/// 与 link_system 的 `-lsystem` 由 forma-lld-wrapper 统一映射为
/// `-lsystem`（见 userspace/.cargo/forma-lld-wrapper.c），此处无需再发
/// 任何链接指令。各程序 build.rs 的 link_libc() 调用保持不动以减少噪音。
pub fn link_libc() {}

/// 链接 dynprobe.so（动态测试探针库，仅动态测试用）
pub fn link_dynlib() {
    let dir = std::env::var("FORMA_DYNLIB_DIR").unwrap_or_else(|_| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../dynlib/target/x86_64-forma-dynamic/release/deps")
            .to_string_lossy()
            .into_owned()
    });
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=dynprobe");
    println!("cargo:rerun-if-env-changed=FORMA_DYNLIB_DIR");
}
