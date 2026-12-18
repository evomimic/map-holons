use map_schema_tool::source_binding::verify_source_roots;
use std::path::Path;

#[test]
fn all_repository_sources_bind() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let roots = ["schema-src", "house-troupe", "visualizer-commons"].map(|path| repo.join(path));
    let findings = verify_source_roots(&roots).unwrap();
    assert!(findings.is_empty(), "{}", findings.join("\n"));
}
