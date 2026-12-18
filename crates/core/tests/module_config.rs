//! The reserved `[core]` table of a module's file and the old `[[module]]` keys: parsing, defaults, errors and
//! warnings.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rustworld_core::config::{
    ConfigError, DEFAULT_INBOX, DEFAULT_LOG_CHANNEL_LEVEL, DatabaseConfig, LoadedConfig,
    ModuleDatabase, load, warnings,
};
use rustworld_log::config::RateConfig;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

const BASE: &str = r#"
[member]
name = "uworld.undernet.org"
id = 900
cert = "c"
key = "k"
network_config = "n"

[database.shared]
url = "postgres://rustworld@localhost/shared"
"#;

/// Writes `rustworld.toml` (`BASE`, `core_extra`, one `[[module]]` `cc` with `entry_extra`) and `cc.toml`
/// (`module`); returns the core path.
fn setup(core_extra: &str, entry_extra: &str, module: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("rustworld-modcfg-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cc.toml"), module).unwrap();
    let path = dir.join("rustworld.toml");
    std::fs::write(
        &path,
        format!(
            "{BASE}{core_extra}\n[[module]]\ninstance = \"cc\"\nkind = \"ccontrol\"\nconfig = \"cc.toml\"\n{entry_extra}\n"
        ),
    )
    .unwrap();
    path
}

fn loaded(module: &str) -> LoadedConfig {
    load(&setup("", "", module)).unwrap()
}

/// The error of loading `module` as the module file: its file must be the module's, and its key as given.
fn invalid(module: &str) -> (PathBuf, String, String) {
    match load(&setup("", "", module)).unwrap_err() {
        ConfigError::Invalid { path, key, message } => (path, key, message),
        other => panic!("{other}"),
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name().unwrap().to_str().unwrap()
}

#[test]
fn the_core_table_is_read_and_taken_out_of_the_module_table() {
    let cfg = loaded(
        "nick = \"UWorld\"\n\
         [core]\ninbox = 2048\n\
         [core.database]\nurl = \"postgres://rw@localhost/cc\"\nmax_connections = 4\n\
         [core.log]\nlevel = \"warn\"\nrate = { lines = 2, per_secs = 1, burst = 3 }\n",
    );
    let (entry, table) = &cfg.modules[0];
    assert_eq!(table.keys().collect::<Vec<_>>(), ["nick"]);
    assert_eq!(entry.inbox(), 2048);
    assert_eq!(entry.database(), Some("cc"));
    assert_eq!(
        entry.own_database(),
        Some(&DatabaseConfig {
            url: "postgres://rw@localhost/cc".into(),
            max_connections: 4,
            min_connections: 1,
            connect_timeout_secs: 5,
        })
    );
    assert_eq!(entry.databases().into_iter().collect::<Vec<_>>(), ["cc"]);
    assert_eq!(entry.settings.log.level(), "warn");
    assert_eq!(
        entry.settings.log.rate(),
        RateConfig {
            lines: 2,
            per_secs: 1,
            burst: 3
        }
    );
    // The core config's entry carries the same settings.
    assert_eq!(&cfg.core.module[0], entry);
    assert!(warnings(&cfg.core).is_empty(), "{:?}", warnings(&cfg.core));
}

#[test]
fn without_a_core_table_everything_is_default() {
    let cfg = loaded("nick = \"UWorld\"\n");
    let entry = &cfg.modules[0].0;
    assert_eq!(entry.inbox(), DEFAULT_INBOX);
    assert_eq!(entry.database(), None);
    assert!(entry.databases().is_empty());
    assert_eq!(entry.settings.log.level(), DEFAULT_LOG_CHANNEL_LEVEL);
    assert_eq!(entry.settings.log.rate(), RateConfig::default());
}

#[test]
fn a_shared_database_is_named() {
    let cfg = loaded("[core]\ndatabase = \"shared\"\n");
    let entry = &cfg.modules[0].0;
    assert_eq!(
        entry.settings.database,
        Some(ModuleDatabase::Shared("shared".into()))
    );
    assert_eq!(entry.database(), Some("shared"));
    assert_eq!(entry.own_database(), None);
}

#[test]
fn bad_core_tables_are_errors_naming_the_module_file_and_key() {
    for (module, key, needle) in [
        ("core = 1\n", "core", "must be a table"),
        ("[core]\nbogus = 1\n", "core", "bogus"),
        ("[core]\ninbox = 0\n", "core.inbox", "out of range"),
        ("[core]\ninbox = 1000001\n", "core.inbox", "out of range"),
        (
            "[core]\ndatabase = \"nope\"\n",
            "core.database",
            "names no [database.*] pool",
        ),
        (
            "[core]\ndatabase = 3\n",
            "core.database",
            "must be the name",
        ),
        (
            "[core.database]\nmax_connections = 2\n",
            "core.database",
            "url",
        ),
        (
            "[core.database]\nurl = \"x\"\nbogus = 1\n",
            "core.database",
            "bogus",
        ),
        ("[core.log]\nlevel = \"loud\"\n", "core.log.level", "loud"),
        (
            "[core.log]\nrate = { lines = 0, per_secs = 1, burst = 1 }\n",
            "core.log.rate",
            "lines",
        ),
    ] {
        let (path, got_key, message) = invalid(module);
        assert_eq!(file_name(&path), "cc.toml", "{module}");
        assert_eq!(got_key, key, "{module}: {message}");
        assert!(message.contains(needle), "{module}: {message}");
    }
}

#[test]
fn an_own_pool_may_not_share_its_name_with_a_shared_one() {
    let path = setup(
        "[database.cc]\nurl = \"postgres://rustworld@localhost/cc\"\n",
        "",
        "[core.database]\nurl = \"postgres://rw@localhost/cc\"\n",
    );
    let ConfigError::Invalid { key, message, .. } = load(&path).unwrap_err() else {
        panic!("not Invalid")
    };
    assert_eq!(key, "core.database");
    assert!(message.contains("[database.cc]"), "{message}");
}

#[test]
fn database_errors_do_not_echo_the_url() {
    let (_, _, message) =
        invalid("[core.database]\nurl = \"postgres://u:s3cr3t@h/db\"\nmax_connections = \"x\"\n");
    assert!(!message.contains("s3cr3t"), "{message}");
}

#[test]
fn a_url_given_as_a_shared_pool_name_is_not_echoed() {
    let (_, key, message) = invalid("[core]\ndatabase = \"postgres://u:s3cr3t@h/db\"\n");
    assert_eq!(key, "core.database");
    assert!(!message.contains("s3cr3t"), "{message}");
    assert!(!message.contains("postgres://"), "{message}");
    assert!(message.contains("names no [database.*] pool"), "{message}");
}

#[test]
fn old_entry_keys_load_with_a_warning_each() {
    let path = setup(
        "",
        "scopes = [\"pseudo\"]\ninbox = 64\ndatabases = [\"shared\"]\ncontrol = true\ntemp_nicks = [\"A\"]",
        "",
    );
    let cfg = load(&path).unwrap();
    let entry = &cfg.modules[0].0;
    assert_eq!(entry.inbox(), 64);
    assert_eq!(
        entry.databases().into_iter().collect::<Vec<_>>(),
        ["shared"]
    );
    let w = warnings(&cfg.core);
    assert_eq!(w.len(), 5, "{w:?}");
    for (key, now) in [
        ("`scopes`", "manifest"),
        ("`inbox`", "[core] table"),
        ("`databases`", "[core.database]"),
        ("`control`", "declares it itself"),
        ("`temp_nicks`", "itself"),
    ] {
        let found = w.iter().find(|m| m.contains(key)).unwrap();
        assert!(found.starts_with("module[0] (cc): "), "{found}");
        assert!(found.contains(now), "{found}");
    }
}

#[test]
fn the_module_file_inbox_wins_over_the_old_key() {
    let cfg = load(&setup("", "inbox = 64", "[core]\ninbox = 128\n")).unwrap();
    assert_eq!(cfg.modules[0].0.inbox(), 128);
}

#[test]
fn the_audit_pool_named_by_a_module_file_is_warned_about() {
    let path = setup(
        "[audit]\ndatabase = \"shared\"\n",
        "",
        "[core]\ndatabase = \"shared\"\n",
    );
    let w = warnings(&load(&path).unwrap().core);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].contains("audit.database") && w[0].contains("cc"),
        "{w:?}"
    );
}
