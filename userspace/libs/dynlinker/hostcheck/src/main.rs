use fontdue::{Font, FontSettings};
fn main() {
    let bytes = std::fs::read("D:/formasrc/boot/forma-boot/assets/fonts/NotoSansMonoCJKsc-Regular.otf").unwrap();
    println!("read {} bytes", bytes.len());
    let t0 = std::time::Instant::now();
    let font = Font::from_bytes(bytes, FontSettings::default()).unwrap();
    println!("from_bytes: {:?}", t0.elapsed());
    let t1 = std::time::Instant::now();
    let (m, b) = font.rasterize_indexed(font.lookup_glyph_index('中'), 16.0);
    println!("raster '中': {}x{} {}B {:?}", m.width, m.height, b.len(), t1.elapsed());
}
