// build-runtime.rs — 统一运行库链接配置
//
// 被各用户态程序 build.rs 通过以下方式引用（集中化配置，避免 40 份重复）：
//   include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../build-runtime.rs"));
//
// 模型对标 macOS libSystem：所有 std 程序链接 libsystem.so（运行期库，
// 提供 errno/syscall 封装与补充符号），再链接 libc.so（官方 libc crate）。
// 路径默认以 CARGO_MANIFEST_DIR 上溯到 userspace 下的构建产物目录，
// 也支持环境变量覆盖：FORMA_SYSTEM_LIB_DIR / FORMA_LIBC_DIR / FORMA_DYNLIB_DIR。

/// 链接 libsystem.so（系统运行时库，含 syscall 封装与 posix 兼容层）
pub fn link_system() {
    let dir = std::env::var("FORMA_SYSTEM_LIB_DIR").unwrap_or_else(|_| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../libsystem/target/x86_64-forma-dynamic/release/deps")
            .to_string_lossy()
            .into_owned()
    });
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=system");
    println!("cargo:rerun-if-env-changed=FORMA_SYSTEM_LIB_DIR");
}

/// 链接 libc.so（官方 libc crate 的 cdylib 产物）
pub fn link_libc() {
    let dir = std::env::var("FORMA_LIBC_DIR").unwrap_or_else(|_| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../libc/target/x86_64-forma-dynamic/release/deps")
            .to_string_lossy()
            .into_owned()
    });
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=c");
    println!("cargo:rerun-if-env-changed=FORMA_LIBC_DIR");
}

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
