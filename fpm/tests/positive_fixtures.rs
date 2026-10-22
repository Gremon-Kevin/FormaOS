#[test]
fn positive_manifest_fixture_is_valid() {
    let manifest = include_str!("../examples/manifest.json");
    fpm_core::parse_manifest(manifest).expect("positive manifest fixture must remain valid");
}

#[test]
fn positive_source_fixture_is_valid() {
    let sources = include_str!("../examples/sources.conf");
    fpm_core::source::parse_sources_conf(sources).expect("positive sources fixture must remain valid");
}
