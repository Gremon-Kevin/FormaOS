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

    // Generate a large set of real exported symbols (70k dynsym entries)
    // for the dynlinker large-symbol-table regression fixture.
    // Contract: the final entry must be named `large_symbol_69999` (the
    // dynlargesymbols test dlsym()s exactly that name); others are s00000..s69998.
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let mut s = String::with_capacity(70_000 * 48);
    for i in 0..70_000usize {
        let name = if i == 69_999 {
            format!("large_symbol_{i:05}")
        } else {
            format!("s{i:05}")
        };
        s.push_str("#[no_mangle]\npub extern \"C\" fn ");
        s.push_str(&name);
        s.push_str("() {}\n");
    }
    std::fs::write(out_dir.join("large_symbols.rs"), s).unwrap();
    println!("cargo:rerun-if-changed=build.rs");
}
