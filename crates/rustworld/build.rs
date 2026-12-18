//! Reads the ircu3 commit the workspace pins (the `rev` of `ircu3-core` in the workspace `Cargo.toml`) into
//! `RUSTWORLD_IRCU3_REV`, for the `rustworld_build_info` metric. `unknown` when it cannot be read.

fn main() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let rev = std::fs::read_to_string(&manifest)
        .ok()
        .and_then(|text| ircu3_rev(&text))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=RUSTWORLD_IRCU3_REV={rev}");
}

/// The first 7 characters of the `rev = "..."` on the `ircu3-core = ` line.
fn ircu3_rev(text: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("ircu3-core"))?;
    let rest = &line[line.find("rev")?..];
    let start = rest.find('"')? + 1;
    let end = start + rest[start..].find('"')?;
    Some(rest[start..end].chars().take(7).collect())
}
