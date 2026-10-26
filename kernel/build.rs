// build.rs — pass linker script and flags for bare-metal ELF output
fn main() {
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-changed=../boot/image/image_config.json");
    println!("cargo:rustc-link-arg=-Tlinker.ld");
    println!("cargo:rustc-link-arg=-nostdlib");
    println!("cargo:rustc-link-arg=-m");
    println!("cargo:rustc-link-arg=elf_x86_64");

    let image = std::fs::read_to_string("../boot/image/image_config.json")
        .expect("read boot/image/image_config.json");
    let key = "\"PATH\": \"";
    let start = image.find(key).expect("image PATH variable") + key.len();
    let end = start + image[start..].find('"').expect("terminated image PATH variable");
    let value = &image[start..end];
    assert!(value.is_ascii() && !value.contains(['\\', '"']), "PATH must be plain ASCII");
    std::fs::write(
        std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("image_defaults.rs"),
        format!("pub const DEFAULT_PATH: &[u8] = b\"{value}\";\n"),
    ).expect("write generated image defaults");
}
