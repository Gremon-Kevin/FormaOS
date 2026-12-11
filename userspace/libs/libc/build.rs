fn main() {
    // 统一走 libsystem：所有经 forma-libc 编译的 std 程序自动链接 libsystem.so，
    // errno 与 syscall 封装符号由 libsystem.so 提供（macOS libSystem 模型）。
    //
    // 自举例外：libsystem.so 自己也在链接 libc，此刻它还不存在，-lsystem 必然
    // 找不到。build.js 在"引导构建 libsystem"那一轮设置本变量跳过这层自引用，
    // 之后正常构建仍按原路径链接。
    if std::env::var("FORMA_LIBC_SKIP_SYSTEM_LINK").as_deref() == Ok("1") {
        println!("cargo:rerun-if-env-changed=FORMA_LIBC_SKIP_SYSTEM_LINK");
        return;
    }
    let libsystem_dir = std::env::var("FORMA_SYSTEM_LIB_DIR").unwrap_or_else(|_| {
        // 默认回退到仓库内构建产物位置（与 userspace/*/build.rs 一致）。
        // deps/ 优先(cargo 常规布局),否则 release/ 顶层——libsystem.so
        // 由其 build.rs 直接产出到顶层,deps/ 在新 cargo 布局下不必然存在。
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../libsystem/target/x86_64-forma/release");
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
    println!("cargo:rerun-if-env-changed=FORMA_LIBC_SKIP_SYSTEM_LINK");
}
