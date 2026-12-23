//! The builder reproduces every document in `spec/v1/examples`, read from disk at test time.

mod common;

use std::{collections::BTreeSet, fs, path::PathBuf};

use astrolab_laravel::core::spec::from_slice;

fn examples() -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/v1/examples");
    let mut paths: Vec<_> = fs::read_dir(dir)
        .expect("examples directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
}

#[test]
fn every_example_document_is_reproduced_by_the_builder() {
    let config = common::example_config().engine_config();
    let mut seen = BTreeSet::new();
    for path in examples() {
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        // Both sides pass through the core's types, so the schema defaults are normalised.
        let expected = from_slice(&fs::read(&path).unwrap()).expect("example is valid");
        let built = common::example(&name)
            .to_spec(&config)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(
            serde_json::to_value(&built).unwrap(),
            serde_json::to_value(&expected).unwrap(),
            "{name}"
        );
        seen.insert(name);
    }
    assert_eq!(seen.len(), 8, "examples read: {seen:?}");
}
