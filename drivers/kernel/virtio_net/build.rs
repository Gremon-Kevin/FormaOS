// kmod 链接参数：本 crate 专属固定基址链接脚本 + freestanding ELF。
// 与根内核 build.rs 同构；-T 走绝对路径（cargo 的 rustc CWD 因版本而异，
// 绝对路径规避），RUSTFLAGS 保持五个 kmod 完全一致 → build-std 产物在
// 共享 target 目录内只构建一次。
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR")
        .replace('\\', "/");
    println!("cargo:rerun-if-changed={dir}/link.ld");
    println!("cargo:rustc-link-arg=-T{dir}/link.ld");
    println!("cargo:rustc-link-arg=-nostdlib");
    println!("cargo:rustc-link-arg=-m");
    println!("cargo:rustc-link-arg=elf_x86_64");
}
