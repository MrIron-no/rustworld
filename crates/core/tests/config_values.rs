//! Config type errors name the key and the expected type, never the value, which may be a secret put in the wrong
//! key (a database URL in a number's place).
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rustworld_core::config::{ConfigError, load};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

const SECRET_URL: &str = "postgres://rw:S3cr3t-pw@db.example/x";

const MEMBER: &str = r#"
[member]
name = "uworld.undernet.org"
id = 900
cert = "/etc/rustworld/member.crt"
key = "/etc/rustworld/member.key"
network_config = "/etc/rustworld/network.toml"
"#;

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "rustworld-config-values-{}-{tag}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, contents: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::write(&path, contents).unwrap();
    path
}

/// Asserts `msg` names `key` and `expected` and shows no part of the secret.
fn assert_redacted(msg: &str, key: &str, expected: &str) {
    for part in ["S3cr3t", "postgres://", "db.example"] {
        assert!(!msg.contains(part), "{msg}");
    }
    assert!(msg.contains(key), "{msg}");
    assert!(msg.contains(expected), "{msg}");
}

#[test]
fn a_url_in_a_numeric_key_of_the_core_file_is_not_echoed() {
    let dir = temp_dir("core");
    let text = format!(
        "{MEMBER}\n[database.cservice]\nurl = \"postgres://rustworld@localhost/cservice\"\nmax_connections = \"{SECRET_URL}\"\n"
    );
    let err = load(&write(&dir, "rustworld.toml", &text)).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    assert_redacted(&err.to_string(), "database.cservice.max_connections", "u32");
}

#[test]
fn a_url_in_a_numeric_key_of_a_module_core_table_is_not_echoed() {
    let dir = temp_dir("module");
    write(
        &dir,
        "m.toml",
        &format!("[core]\ninbox = \"{SECRET_URL}\"\n"),
    );
    let text = format!(
        "{MEMBER}\n[[module]]\ninstance = \"debug\"\nkind = \"debug\"\nconfig = \"m.toml\"\n"
    );
    let err = load(&write(&dir, "rustworld.toml", &text)).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("m.toml"), "{msg}");
    assert_redacted(&msg, "inbox", "usize");
}

#[test]
fn a_url_in_a_numeric_key_of_a_module_own_pool_is_not_echoed() {
    let dir = temp_dir("pool");
    write(
        &dir,
        "m.toml",
        &format!(
            "[core.database]\nurl = \"postgres://rustworld@localhost/x\"\nmax_connections = \"{SECRET_URL}\"\n"
        ),
    );
    let text = format!(
        "{MEMBER}\n[[module]]\ninstance = \"debug\"\nkind = \"debug\"\nconfig = \"m.toml\"\n"
    );
    let err = load(&write(&dir, "rustworld.toml", &text)).unwrap_err();
    assert_redacted(&err.to_string(), "max_connections", "u32");
}

#[test]
fn an_unknown_variant_is_not_echoed() {
    let dir = temp_dir("variant");
    let text = format!(
        "{MEMBER}\n[database.cservice]\nurl = \"postgres://rustworld@localhost/cservice\"\n\n[[api.token]]\nname = \"ops\"\nhash = \"x\"\nmodules = [\"*\"]\naccess = \"{SECRET_URL}\"\n"
    );
    let err = load(&write(&dir, "rustworld.toml", &text)).unwrap_err();
    assert_redacted(&err.to_string(), "access", "read");
}
