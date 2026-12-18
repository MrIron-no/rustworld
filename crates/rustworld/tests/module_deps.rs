//! Modules must not depend on `rustworld-log` directly: its `runtime::emit` is the one way to log under the reserved
//! `module::*` and `audit::*` targets, and only the core may call it (see `rustworld_log::runtime`). A test-only
//! (dev-)dependency is fine.
#![allow(clippy::unwrap_used)]

use std::path::Path;

#[test]
fn no_module_crate_depends_on_rustworld_log() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut checked = 0;
    for entry in std::fs::read_dir(&crates).unwrap() {
        let dir = entry.unwrap().path();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("mod-") {
            continue;
        }
        let manifest: toml::Table =
            toml::from_str(&std::fs::read_to_string(dir.join("Cargo.toml")).unwrap()).unwrap();
        let deps = manifest
            .get("dependencies")
            .and_then(|d| d.as_table())
            .cloned()
            .unwrap_or_default();
        assert!(
            !deps.contains_key("rustworld-log"),
            "crates/{name} depends on rustworld-log; modules log through rustworld-core only"
        );
        // Target-specific dependency tables count too.
        if let Some(targets) = manifest.get("target").and_then(|t| t.as_table()) {
            for (cfg, table) in targets {
                let has = table
                    .get("dependencies")
                    .and_then(|d| d.as_table())
                    .is_some_and(|d| d.contains_key("rustworld-log"));
                assert!(!has, "crates/{name} depends on rustworld-log for {cfg}");
            }
        }
        checked += 1;
    }
    assert!(checked >= 3, "found only {checked} module crates");
}
