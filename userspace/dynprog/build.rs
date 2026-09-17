fn main() {
    let system_dir = std::env::var("FORMA_SYSTEM_LIB_DIR")
        .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../libsystem/target/x86_64-forma-dynamic/release/deps").to_string_lossy().into_owned());
    println!("cargo:rustc-link-search=native={system_dir}");
    println!("cargo:rustc-link-lib=dylib=system");

    let libc_dir = std::env::var("FORMA_LIBC_DIR")
        .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../libc/target/x86_64-forma-dynamic/release/deps").to_string_lossy().into_owned());
    println!("cargo:rustc-link-search=native={libc_dir}");
    println!("cargo:rustc-link-lib=dylib=c");
    println!("cargo:rerun-if-env-changed=FORMA_LIBC_DIR");

    let dynlib_dir = std::env::var("FORMA_DYNLIB_DIR")
        .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../dynlib/target/x86_64-forma-dynamic/release/deps").to_string_lossy().into_owned());
    println!("cargo:rustc-link-search=native={dynlib_dir}");
    println!("cargo:rustc-link-lib=dylib=dynprobe");
    println!("cargo:rerun-if-env-changed=FORMA_DYNLIB_DIR");
}
