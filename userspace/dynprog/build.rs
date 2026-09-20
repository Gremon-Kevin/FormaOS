include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../build-runtime.rs"));

fn main() {
    link_system();
    link_libc();
    link_dynlib();
}
