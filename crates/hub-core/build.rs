//! Embeds the repository's `catalog/` as the seed catalog (ADR-0047): its
//! `index.json` and every entry the index names. Checking them is the
//! catalog module's job at run time; this only refuses paths that leave
//! `catalog/`.

use std::path::{Component, Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let catalog = manifest.join("../../catalog");
    let index = catalog.join("index.json");
    println!("cargo:rerun-if-changed={}", catalog.display());
    println!("cargo:rerun-if-changed={}", index.display());

    let text = std::fs::read_to_string(&index)
        .unwrap_or_else(|e| panic!("{} cannot be read: {e}", index.display()));
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("{} is not JSON: {e}", index.display()));
    let mut entries = String::new();
    for entry in parsed["entries"].as_array().into_iter().flatten() {
        let Some(url) = entry["entryUrl"].as_str() else {
            continue;
        };
        let relative = Path::new(url);
        assert!(
            relative
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
            "{url}: an entryUrl must stay inside catalog/"
        );
        let path = catalog.join(relative);
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_file() {
            entries.push_str(&format!(
                "    ({url:?}, include_str!({:?})),\n",
                path.display().to_string()
            ));
        }
    }
    let seed = format!(
        "pub(crate) const INDEX: &str = include_str!({:?});\npub(crate) const ENTRIES: &[(&str, &str)] = &[\n{entries}];\n",
        index.display().to_string()
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo")).join("seed.rs");
    std::fs::write(&out, seed)
        .unwrap_or_else(|e| panic!("{} cannot be written: {e}", out.display()));
}
