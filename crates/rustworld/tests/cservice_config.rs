//! The binary knows mod.cservice: `check-config` accepts the shipped example config with the cservice entry enabled,
//! and refuses a GNUWorld key that is not ported, naming it.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-cs-{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("modules")).unwrap();
    dir
}

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn check_config(path: &Path) -> Output {
    Command::new(BIN)
        .args(["check-config", "--config", path.to_str().unwrap()])
        .env_remove("RUSTWORLD_ALLOW_FAKE")
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The example config with the cservice entry enabled and its module file replaced by `module` (the example's when
/// `None`).
fn example(name: &str, module: Option<&str>) -> PathBuf {
    let dir = temp_dir(name);
    let text = std::fs::read_to_string(examples().join("rustworld.toml")).unwrap();
    let mut current = String::new();
    let mut out = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("instance = \"") {
            current = rest.split('"').next().unwrap_or("").to_owned();
        }
        if current == "cservice" && line.starts_with("enabled = ") {
            out.push_str("enabled = true\n");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    // The example keeps its log and network cache in /var/lib/rustworld, which check-config probes.
    let out = out
        .replace(
            "path = \"/var/lib/rustworld/rustworld.log\"",
            &format!("path = \"{}\"", dir.join("rustworld.log").display()),
        )
        .replace(
            "network_cache = \"/var/lib/rustworld/network-cache.json\"",
            &format!(
                "network_cache = \"{}\"",
                dir.join("network-cache.json").display()
            ),
        );
    assert!(
        out.contains("kind = \"cservice\"\nconfig = \"modules/cservice.toml\"\nenabled = true")
    );
    std::fs::write(dir.join("rustworld.toml"), out).unwrap();
    for file in ["debug.toml", "s3test.toml", "cloner.toml", "dronescan.toml"] {
        std::fs::copy(
            examples().join("modules").join(file),
            dir.join("modules").join(file),
        )
        .unwrap();
    }
    let module = module.map_or_else(
        || std::fs::read_to_string(examples().join("modules/cservice.toml")).unwrap(),
        str::to_owned,
    );
    std::fs::write(dir.join("modules/cservice.toml"), module).unwrap();
    dir.join("rustworld.toml")
}

#[test]
fn the_example_is_valid_with_cservice_enabled() {
    let out = check_config(&example("example", None));
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        !stderr(&out).contains("warning:"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn an_unported_gnuworld_key_is_refused_naming_it() {
    let out = check_config(&example("unported", Some("w_nick = \"W\"\n")));
    assert!(!out.status.success());
    assert!(stderr(&out).contains("w_nick"), "stderr: {}", stderr(&out));
}
