fn main() {
    // 统一走 libsystem：所有经 forma-libc 编译的 std 程序自动链接 libsystem.so，
    // errno 与 syscall 封装符号由 libsystem.so 提供（macOS libSystem 模型）。
    let libsystem_dir = std::env::var("FORMA_SYSTEM_LIB_DIR").unwrap_or_else(|_| {
        // 默认回退到仓库内构建产物位置（与 userspace/*/build.rs 一致）。
        // deps/ 优先(cargo 常规布局),否则 release/ 顶层——libsystem.so
        // 由其 build.rs 直接产出到顶层,deps/ 在新 cargo 布局下不必然存在。
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../libsystem/target/x86_64-forma-dynamic/release");
        let deps = base.join("deps");
        if deps.is_dir() {
            deps.to_string_lossy().into_owned()
        } else {
            base.to_string_lossy().into_owned()
        }
    });
    println!("cargo:rustc-link-search=native={libsystem_dir}");
    println!("cargo:rustc-link-lib=dylib=system");
    println!("cargo:rerun-if-env-changed=FORMA_SYSTEM_LIB_DIR");
}
