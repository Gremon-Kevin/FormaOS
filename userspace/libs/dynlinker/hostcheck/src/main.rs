use fontdue::{Font, FontSettings};
fn main() {
    // 字体路径相对本 crate 定位（../.. = 仓库根），不写死盘符/用户名。
    let font_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../boot/loader/assets/fonts/NotoSansMonoCJKsc-Regular.otf"
    );
    let bytes = std::fs::read(font_path).unwrap();
    println!("read {} bytes", bytes.len());
    let t0 = std::time::Instant::now();
    let font = Font::from_bytes(bytes, FontSettings::default()).unwrap();
    println!("from_bytes: {:?}", t0.elapsed());
    let t1 = std::time::Instant::now();
    let (m, b) = font.rasterize_indexed(font.lookup_glyph_index('中'), 16.0);
    println!("raster '中': {}x{} {}B {:?}", m.width, m.height, b.len(), t1.elapsed());
}
