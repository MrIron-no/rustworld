//! Config loading: defaults, example files, module and stealth-name validation, and error messages that name the
//! file and key without echoing config text (which may hold secrets).
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rustworld_core::config::{
    Access, Backend, ConfigError, LoadedConfig, ModuleSettings, load, load_module, warnings,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fresh, empty directory under the system temp dir, unique per test call.
fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "rustworld-config-test-{}-{tag}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, contents: &str) -> PathBuf {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, contents).unwrap();
    path
}

const BASE: &str = r#"
[member]
name = "uworld.undernet.org"
id = 900
cert = "/etc/rustworld/member.crt"
key = "/etc/rustworld/member.key"
network_config = "/etc/rustworld/network.toml"

[database.cservice]
url = "postgres://rustworld@localhost/cservice"
"#;

fn module(instance: &str, config: &str, extra: &str) -> String {
    format!(
        "\n[[module]]\ninstance = \"{instance}\"\nkind = \"debug\"\nconfig = \"{config}\"\n{extra}\n"
    )
}

fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

/// The example configs shipped in the repository load.
#[test]
fn examples_load() {
    let loaded: LoadedConfig = load(&examples_dir().join("rustworld.toml")).unwrap();
    let core = &loaded.core;
    assert_eq!(core.member.name, "uworld.undernet.org");
    assert_eq!(core.member.id, 900);
    assert!(!core.member.allow_unreleased_rules);
    assert_eq!(core.member.backend, Backend::Ircu3);
    // It joins from a seed.
    assert_eq!(core.member.network_config, None);
    assert_eq!(core.member.seed.len(), 1);
    assert!(core.member.network_cache.is_some());
    assert_eq!(
        core.logging.get("default").and_then(|v| v.as_str()),
        Some("info")
    );
    // No shared database pool: ccontrol has its own in its module config.
    assert!(core.database.is_empty());
    assert_eq!(core.api.bind, "127.0.0.1:8095");
    assert_eq!(core.api.token.len(), 1);
    assert_eq!(core.api.token[0].access, Access::Write);
    assert_eq!(core.api.token[0].modules, vec!["*".to_string()]);
    assert_eq!(core.api.token[0].hash, "<output of: rustworld hash-token>");
    assert_eq!(core.upgrade.max_freeze_ms, 500);
    assert_eq!(loaded.modules.len(), 1);
    let (entry, table) = &loaded.modules[0];
    assert_eq!(entry.instance, "debug");
    assert_eq!(entry.inbox(), 1024);
    assert_eq!(entry.scopes, None);
    assert_eq!(entry.control, None);
    assert_eq!(entry.settings, ModuleSettings::default());
    assert_eq!(
        table.get("presence").and_then(|v| v.as_str()),
        Some("stealth")
    );
    assert_eq!(loaded.base_dir, examples_dir());

    let (again_entry, again) = load_module(&loaded.base_dir, entry, &core.database).unwrap();
    assert_eq!(&again, table);
    assert_eq!(&again_entry, entry);
}

/// Omitted settings take their documented defaults.
#[test]
fn defaults_apply() {
    let dir = temp_dir("defaults");
    write(&dir, "m.toml", "");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}{}", module("debug", "m.toml", "")),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(loaded.core.member.backend, Backend::Ircu3);
    assert!(!loaded.core.member.allow_unreleased_rules);
    assert_eq!(loaded.core.member.network_admin_key, None);
    assert_eq!(loaded.core.member.max_rules_version, None);
    let mut member = loaded.core.member.clone();
    assert_eq!(
        member.highest_rules_version(),
        ircu3_core::rules::SUPPORTED_MAX_RULES
    );
    member.allow_unreleased_rules = true;
    assert_eq!(
        member.highest_rules_version(),
        ircu3_core::rules::UNRELEASED_MAX_RULES
    );
    assert!(loaded.core.member.peer.is_empty());
    assert!(loaded.core.logging.is_empty());
    assert_eq!(loaded.core.api.bind, "127.0.0.1:8095");
    assert_eq!(loaded.core.api.tls_cert, "");
    assert_eq!(loaded.core.api.tls_key, "");
    assert!(loaded.core.api.token.is_empty());
    assert_eq!(loaded.core.upgrade.max_freeze_ms, 500);
    assert_eq!(loaded.core.upgrade.binary, None);
    assert_eq!(loaded.core.upgrade.socket, None);
    let db = &loaded.core.database["cservice"];
    assert_eq!(
        (
            db.max_connections,
            db.min_connections,
            db.connect_timeout_secs
        ),
        (8, 1, 5)
    );
    let entry = &loaded.modules[0].0;
    assert!(entry.enabled);
    assert_eq!(entry.inbox(), 1024);
    assert_eq!(entry.databases, None);
    assert!(entry.databases().is_empty());
    assert_eq!(entry.database(), None);
    assert_eq!(entry.scopes, None);
    assert_eq!(entry.control, None);
    assert_eq!(entry.temp_nicks, None);
    assert_eq!(entry.settings, ModuleSettings::default());
}

/// The ircu3 member fields (peers, listen address and so on) parse.
#[test]
fn member_ircu3_fields_parse() {
    let dir = temp_dir("member-ircu3");
    let text = BASE.replace(
        "network_config = \"/etc/rustworld/network.toml\"\n",
        concat!(
            "network_config = \"/etc/rustworld/network.toml\"\n",
            "network_admin_key = \"0707070707070707070707070707070707070707070707070707070707070707\"\n",
            "max_rules_version = 1\n",
            "[[member.peer]]\n",
            "name = \"hub1.undernet.org\"\n",
            "address = \"hub1.undernet.org:7000\"\n",
            "[[member.peer]]\n",
            "name = \"hub2.undernet.org\"\n",
            "address = \"192.0.2.2:7000\"\n",
        ),
    );
    let core = write(&dir, "rustworld.toml", &text);
    let member = load(&core).unwrap().core.member;
    assert_eq!(
        member.network_admin_key.as_deref(),
        Some("0707070707070707070707070707070707070707070707070707070707070707")
    );
    assert_eq!(member.max_rules_version, Some(1));
    assert_eq!(member.highest_rules_version(), 1);
    assert_eq!(member.peer.len(), 2);
    assert_eq!(member.peer[0].name, "hub1.undernet.org");
    assert_eq!(member.peer[0].address, "hub1.undernet.org:7000");
    assert_eq!(member.peer[1].name, "hub2.undernet.org");
    assert_eq!(member.peer[1].address, "192.0.2.2:7000");
}

/// An unknown key in a member peer table is rejected.
#[test]
fn member_peer_unknown_key_rejected() {
    let dir = temp_dir("member-peer-unknown");
    let text = BASE.replace(
        "network_config = \"/etc/rustworld/network.toml\"\n",
        "network_config = \"/etc/rustworld/network.toml\"\n[[member.peer]]\nname = \"h\"\naddress = \"h:1\"\nport = 1\n",
    );
    let core = write(&dir, "rustworld.toml", &text);
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err}");
    assert!(err.to_string().contains("port"), "{err}");
}

/// Two modules with the same instance name are rejected.
#[test]
fn duplicate_instance_rejected() {
    let dir = temp_dir("dupinst");
    write(&dir, "a.toml", "");
    write(&dir, "b.toml", "");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}{}",
            module("debug", "a.toml", ""),
            module("debug", "b.toml", "")
        ),
    );
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains(&core.display().to_string()), "{msg}");
    assert!(msg.contains("module[1].instance"), "{msg}");
    assert!(msg.contains("\"debug\""), "{msg}");
}

/// Two modules claiming the same stealth name are rejected.
#[test]
fn duplicate_stealth_name_rejected() {
    let dir = temp_dir("dupstealth");
    write(
        &dir,
        "modules/debug.toml",
        "presence = \"stealth\"\nstealth_names = [\"debug\"]\n",
    );
    let second = write(
        &dir,
        "modules/debug2.toml",
        "presence = \"stealth\"\nstealth_names = [\"other\", \"debug\"]\n",
    );
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}{}",
            module("debug", "modules/debug.toml", ""),
            module("debug2", "modules/debug2.toml", "")
        ),
    );
    let err = load(&core).unwrap_err();
    match &err {
        ConfigError::Invalid { path, key, message } => {
            assert_eq!(
                message,
                "stealth name \"debug\" claimed by both \"debug\" and \"debug2\""
            );
            assert_eq!(path, &second);
            assert_eq!(key, "stealth_names");
        }
        other => panic!("unexpected error {other:?}"),
    }
}

/// Stealth names clash when they differ only by IRC case folding.
#[test]
fn stealth_clash_is_case_insensitive() {
    let dir = temp_dir("stealthcase");
    write(
        &dir,
        "a.toml",
        "presence = \"stealth\"\nstealth_names = [\"Debug[x]\"]\n",
    );
    write(
        &dir,
        "b.toml",
        "presence = \"stealth\"\nstealth_names = [\"dEBUG{X}\"]\n",
    );
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}{}",
            module("alpha", "a.toml", ""),
            module("beta", "b.toml", "")
        ),
    );
    let err = load(&core).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("claimed by both \"alpha\" and \"beta\""),
        "{msg}"
    );
}

/// `stealth_names` of a module that is not in stealth presence are not checked for clashes.
#[test]
fn stealth_names_ignored_when_not_stealth() {
    let dir = temp_dir("pseudo");
    write(
        &dir,
        "a.toml",
        "presence = \"stealth\"\nstealth_names = [\"debug\"]\n",
    );
    write(
        &dir,
        "b.toml",
        "presence = \"pseudo\"\nstealth_names = [\"debug\"]\n",
    );
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}{}",
            module("alpha", "a.toml", ""),
            module("beta", "b.toml", "")
        ),
    );
    load(&core).unwrap();
}

/// A module referring to an undefined database is rejected.
#[test]
fn unknown_database_rejected() {
    let dir = temp_dir("unkdb");
    write(&dir, "a.toml", "");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}",
            module("debug", "a.toml", "databases = [\"cservice\", \"nope\"]")
        ),
    );
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains(&core.display().to_string()), "{msg}");
    assert!(msg.contains("module[0].databases"), "{msg}");
    assert!(msg.contains("names no [database.*] pool"), "{msg}");

    // A URL put where a pool name goes is not echoed.
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}",
            module(
                "debug",
                "a.toml",
                "databases = [\"postgres://u:s3cr3t@h/db\"]"
            )
        ),
    );
    let msg = load(&core).unwrap_err().to_string();
    assert!(msg.contains("module[0].databases"), "{msg}");
    assert!(!msg.contains("s3cr3t"), "{msg}");
}

/// `[audit] database` must name a `[database.*]` pool; without `[audit]` there is no audit database.
#[test]
fn audit_database_must_be_known() {
    let dir = temp_dir("audit");
    let core = write(&dir, "rustworld.toml", BASE);
    assert_eq!(load(&core).unwrap().core.audit, None);

    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[audit]\ndatabase = \"cservice\"\n"),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(loaded.core.audit.unwrap().database, "cservice");

    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[audit]\ndatabase = \"nope\"\n"),
    );
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("audit.database"), "{msg}");
    assert!(msg.contains("names no [database.*] pool"), "{msg}");

    // A URL put where a pool name goes is not echoed.
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[audit]\ndatabase = \"postgres://u:s3cr3t@h/db\"\n"),
    );
    let msg = load(&core).unwrap_err().to_string();
    assert!(msg.contains("audit.database"), "{msg}");
    assert!(!msg.contains("s3cr3t"), "{msg}");

    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[audit]\ndatabase = \"cservice\"\nextra = 1\n"),
    );
    assert!(matches!(
        load(&core).unwrap_err(),
        ConfigError::Parse { .. }
    ));
}

/// The audit database shared with a module is allowed but warned about: the module's role could rewrite the audit log.
#[test]
fn audit_database_shared_with_a_module_warns() {
    #[derive(Clone, Default)]
    struct Warns(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warns {
        fn on_event(&self, e: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
            struct V(String);
            impl tracing::field::Visit for V {
                fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                    self.0.push_str(&format!(" {}={v:?}", f.name()));
                }
            }
            if *e.metadata().level() == tracing::Level::WARN {
                let mut v = V(String::new());
                e.record(&mut v);
                self.0.lock().unwrap().push(v.0);
            }
        }
    }
    use tracing_subscriber::layer::SubscriberExt;

    let dir = temp_dir("auditshared");
    write(&dir, "a.toml", "[core]\ndatabase = \"cservice\"\n");
    let separate = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}\n[database.audit]\nurl = \"postgres://audit@localhost/cservice\"\n[audit]\ndatabase = \"audit\"\n{}",
            module("debug", "a.toml", "")
        ),
    );
    assert!(warnings(&load(&separate).unwrap().core).is_empty());

    let shared = write(
        &dir,
        "shared.toml",
        &format!(
            "{BASE}\n[audit]\ndatabase = \"cservice\"\n{}",
            module("debug", "a.toml", "")
        ),
    );
    let warns = Warns::default();
    let loaded = tracing::subscriber::with_default(
        tracing_subscriber::registry().with(warns.clone()),
        || load(&shared),
    )
    .unwrap();
    let w = warnings(&loaded.core);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("audit.database"), "{w:?}");
    assert!(w[0].contains("\"cservice\""), "{w:?}");
    assert!(w[0].contains("debug"), "{w:?}");
    // `load` itself does not log (at startup logging is not up yet): its callers report the warnings.
    let logged = warns.0.lock().unwrap().clone();
    assert!(logged.is_empty(), "{logged:?}");
}

/// Invalid instance names are rejected.
#[test]
fn bad_instance_name_rejected() {
    for bad in [
        "",
        "Debug",
        "1debug",
        "-debug",
        "de bug",
        "debug.x",
        "a23456789012345678901234567890123",
    ] {
        let dir = temp_dir("badname");
        write(&dir, "a.toml", "");
        let core = write(
            &dir,
            "rustworld.toml",
            &format!("{BASE}{}", module(bad, "a.toml", "")),
        );
        let err = load(&core).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { .. }), "{bad}: {err:?}");
        assert!(err.to_string().contains("module[0].instance"), "{err}");
    }
    for good in ["a", "d_e-b9", "a2345678901234567890123456789012"] {
        let dir = temp_dir("goodname");
        write(&dir, "a.toml", "");
        let core = write(
            &dir,
            "rustworld.toml",
            &format!("{BASE}{}", module(good, "a.toml", "")),
        );
        load(&core).unwrap();
    }
}

/// A missing module config file is an error that names the path.
#[test]
fn missing_module_file_errors_with_path() {
    let dir = temp_dir("missing");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}{}", module("debug", "modules/absent.toml", "")),
    );
    let err = load(&core).unwrap_err();
    match &err {
        ConfigError::Io { path, .. } => assert_eq!(path, &dir.join("modules/absent.toml")),
        other => panic!("unexpected error {other:?}"),
    }
    assert!(err.to_string().contains("absent.toml"), "{err}");
}

/// An absolute module config path is used unchanged instead of being joined to the config directory.
#[test]
fn absolute_module_path_is_used_as_is() {
    let dir = temp_dir("abs");
    let other = temp_dir("abs-other");
    let m = write(&other, "m.toml", "presence = \"pseudo\"\n");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}{}", module("debug", &m.display().to_string(), "")),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(
        loaded.modules[0].1.get("presence").and_then(|v| v.as_str()),
        Some("pseudo")
    );
}

/// An unknown key is an error naming the file and the key.
#[test]
fn unknown_key_errors_with_file_and_key() {
    let dir = temp_dir("unkkey");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[api]\nbind = \"127.0.0.1:1\"\nbogus_key = 1\n"),
    );
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains(&core.display().to_string()), "{msg}");
    assert!(msg.contains("bogus_key"), "{msg}");
}

/// The config file of a disabled module is not read.
#[test]
fn disabled_module_file_not_read() {
    let dir = temp_dir("disabled");
    write(&dir, "a.toml", "");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}{}",
            module("alpha", "a.toml", ""),
            module("beta", "does-not-exist.toml", "enabled = false")
        ),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(loaded.modules.len(), 1);
    assert_eq!(loaded.modules[0].0.instance, "alpha");
}

/// A missing core config file is an I/O error.
#[test]
fn missing_core_file_is_io_error() {
    let dir = temp_dir("nocore");
    let path = dir.join("rustworld.toml");
    let err = load(&path).unwrap_err();
    assert!(matches!(err, ConfigError::Io { .. }), "{err:?}");
    assert!(err.to_string().contains("rustworld.toml"));
}

/// A TOML parse error never quotes the offending line, which may hold a secret URL.
#[test]
fn parse_error_does_not_echo_secret_url_line() {
    let dir = temp_dir("leak-url");
    let text = BASE.replace(
        "url = \"postgres://rustworld@localhost/cservice\"",
        "url = \"postgres://u:S3cr3t@db/x",
    );
    let core = write(&dir, "rustworld.toml", &text);
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(!msg.contains("S3cr3t"), "{msg}");
    assert!(msg.contains("line "), "{msg}");
    assert!(msg.contains("column "), "{msg}");
}

/// A TOML parse error never quotes the offending line, which may hold an API token hash.
#[test]
fn parse_error_does_not_echo_token_hash_line() {
    let dir = temp_dir("leak-hash");
    let text = format!(
        "{BASE}\n[api]\n[[api.token]]\nname = \"ops\"\nhash = \"$argon2id$v=19$SECRETHASHVALUE\" junk\nmodules = [\"*\"]\naccess = \"read\"\n"
    );
    let core = write(&dir, "rustworld.toml", &text);
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(!msg.contains("SECRETHASHVALUE"), "{msg}");
    assert!(!msg.contains("argon2id"), "{msg}");
}

/// A parse error in a module config never quotes the offending line.
#[test]
fn module_parse_error_does_not_echo_line() {
    let dir = temp_dir("leak-module");
    write(&dir, "m.toml", "password = \"hunter2-S3cr3t\n");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}{}", module("debug", "m.toml", "")),
    );
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(!msg.contains("S3cr3t"), "{msg}");
    assert!(msg.contains("m.toml"), "{msg}");
}

/// An API config with only one of the TLS certificate and key is rejected.
#[test]
fn half_tls_config_rejected() {
    for (cert, key) in [("/etc/c.pem", ""), ("", "/etc/k.pem")] {
        let dir = temp_dir("half-tls");
        let core = write(
            &dir,
            "rustworld.toml",
            &format!("{BASE}\n[api]\ntls_cert = \"{cert}\"\ntls_key = \"{key}\"\n"),
        );
        let err = load(&core).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
        assert!(
            err.to_string()
                .contains("api: tls_cert and tls_key must both be set or both be empty"),
            "{err}"
        );
    }
    let dir = temp_dir("full-tls");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[api]\ntls_cert = \"/etc/c.pem\"\ntls_key = \"/etc/k.pem\"\n"),
    );
    load(&core).unwrap();
}

/// Module inbox sizes outside the allowed bounds are rejected.
#[test]
fn inbox_bounds_validated() {
    for (inbox, ok) in [(0, false), (1, true), (1_000_000, true), (1_000_001, false)] {
        let dir = temp_dir("inbox");
        write(&dir, "m.toml", "");
        let core = write(
            &dir,
            "rustworld.toml",
            &format!(
                "{BASE}{}",
                module("debug", "m.toml", &format!("inbox = {inbox}"))
            ),
        );
        match load(&core) {
            Ok(_) => assert!(ok, "inbox {inbox} accepted"),
            Err(err) => {
                assert!(!ok, "inbox {inbox} rejected: {err}");
                assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
                assert!(err.to_string().contains("module[0].inbox"), "{err}");
            }
        }
    }
}

/// `temp_nicks` patterns parse; an empty pattern or one with a space is rejected with its key.
#[test]
fn temp_nicks_validated() {
    let dir = temp_dir("temp-nicks");
    write(&dir, "m.toml", "");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}{}",
            module("debug", "m.toml", "temp_nicks = [\"Announce\", \"Ann*\"]")
        ),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(
        loaded.modules[0].0.temp_nicks.as_deref(),
        Some(&["Announce".to_owned(), "Ann*".to_owned()][..])
    );

    for bad in ["\"\"", "\"a b\"", "\"a\\tb\""] {
        let dir = temp_dir("temp-nicks-bad");
        write(&dir, "m.toml", "");
        let core = write(
            &dir,
            "rustworld.toml",
            &format!(
                "{BASE}{}",
                module("debug", "m.toml", &format!("temp_nicks = [\"A\", {bad}]"))
            ),
        );
        let err = load(&core).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { .. }), "{bad}: {err:?}");
        assert!(
            err.to_string().contains("module[0].temp_nicks[1]"),
            "{bad}: {err}"
        );
    }
}

/// `[upgrade] binary` must be an absolute path; `max_freeze_ms` is read as given.
#[test]
fn upgrade_binary_must_be_absolute() {
    let dir = temp_dir("upgrade-binary");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!(
            "{BASE}\n[upgrade]\nbinary = \"/usr/local/bin/rustworld-next\"\nmax_freeze_ms = 800\n"
        ),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(
        loaded.core.upgrade.binary.as_deref(),
        Some(Path::new("/usr/local/bin/rustworld-next"))
    );
    assert_eq!(loaded.core.upgrade.max_freeze_ms, 800);
    assert!(warnings(&loaded.core).is_empty());

    let core = write(
        &dir,
        "relative.toml",
        &format!("{BASE}\n[upgrade]\nbinary = \"bin/rustworld\"\n"),
    );
    let err = load(&core).unwrap_err();
    assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    assert!(
        err.to_string()
            .contains("upgrade.binary: must be an absolute path"),
        "{err}"
    );
}

/// `max_freeze_ms` of 0 can never be met and is refused, and so is one over 10 s; one over 2 s (the peers' reachability
/// timeout) loads with a warning.
#[test]
fn upgrade_max_freeze_ms_is_bounded() {
    let dir = temp_dir("upgrade-freeze");
    let freeze = |name: &str, ms: u64| {
        write(
            &dir,
            name,
            &format!("{BASE}\n[upgrade]\nmax_freeze_ms = {ms}\n"),
        )
    };
    for (name, ms, why) in [
        ("zero.toml", 0, "must be at least 1"),
        ("long.toml", 10_001, "must be at most 10000"),
    ] {
        let err = load(&freeze(name, ms)).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
        assert!(
            err.to_string()
                .contains(&format!("upgrade.max_freeze_ms: {why}")),
            "{err}"
        );
    }
    let at_most = load(&freeze("ten.toml", 10_000)).unwrap();
    let w = warnings(&at_most.core);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("upgrade.max_freeze_ms (10000 ms)"), "{w:?}");
    assert!(w[0].contains("2 s"), "{w:?}");
    let two = load(&freeze("two.toml", 2000)).unwrap();
    assert!(warnings(&two.core).is_empty());
}

/// The old `[upgrade] socket` key still loads, so existing configs keep working, and is reported as unused.
#[test]
fn old_upgrade_socket_key_loads_with_a_warning() {
    let dir = temp_dir("upgrade-socket");
    let core = write(
        &dir,
        "rustworld.toml",
        &format!("{BASE}\n[upgrade]\nsocket = \"/run/rustworld/upgrade.sock\"\n"),
    );
    let loaded = load(&core).unwrap();
    assert_eq!(loaded.core.upgrade.max_freeze_ms, 500);
    let w = warnings(&loaded.core);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("upgrade.socket"), "{w:?}");
    assert!(w[0].contains("ignored"), "{w:?}");
}

/// `[metrics]` is optional; its `bind` must be set and differ from the API's, a `token_hash` must not be empty, and
/// a listener off loopback without a token is warned about.
#[test]
fn metrics_section_is_validated() {
    let dir = temp_dir("metrics");
    let none = load(&write(&dir, "none.toml", BASE)).unwrap();
    assert_eq!(none.core.metrics, None);

    let ok = write(
        &dir,
        "ok.toml",
        &format!("{BASE}\n[metrics]\nbind = \"127.0.0.1:9095\"\ntoken_hash = \"$argon2id$x\"\n"),
    );
    let loaded = load(&ok).unwrap();
    let m = loaded.core.metrics.as_ref().unwrap();
    assert_eq!(m.bind, "127.0.0.1:9095");
    assert_eq!(m.token_hash.as_deref(), Some("$argon2id$x"));
    assert!(warnings(&loaded.core).is_empty());

    for (name, text, why) in [
        (
            "empty.toml",
            "bind = \"\"\n",
            "metrics.bind: must not be empty",
        ),
        (
            "same.toml",
            "bind = \"127.0.0.1:8095\"\n",
            "metrics.bind: must differ from api.bind",
        ),
        (
            "hash.toml",
            "bind = \"127.0.0.1:9095\"\ntoken_hash = \"\"\n",
            "metrics.token_hash: must not be empty",
        ),
        (
            "unknown.toml",
            "bind = \"127.0.0.1:9095\"\npath = \"/m\"\n",
            "path",
        ),
        ("missing.toml", "token_hash = \"h\"\n", "bind"),
    ] {
        let err = load(&write(&dir, name, &format!("{BASE}\n[metrics]\n{text}"))).unwrap_err();
        assert!(err.to_string().contains(why), "{name}: {err}");
    }

    let open = write(
        &dir,
        "open.toml",
        &format!("{BASE}\n[metrics]\nbind = \"0.0.0.0:9095\"\n"),
    );
    let w = warnings(&load(&open).unwrap().core);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("metrics.bind 0.0.0.0:9095"), "{w:?}");

    // A token on a non-loopback bind travels in clear: the listener has no TLS.
    let exposed = write(
        &dir,
        "exposed.toml",
        &format!("{BASE}\n[metrics]\nbind = \"0.0.0.0:9095\"\ntoken_hash = \"$argon2id$x\"\n"),
    );
    let w = warnings(&load(&exposed).unwrap().core);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("metrics.bind 0.0.0.0:9095"), "{w:?}");
    assert!(w[0].contains("in clear"), "{w:?}");
    let local = write(
        &dir,
        "local.toml",
        &format!("{BASE}\n[metrics]\nbind = \"127.0.0.1:9095\"\ntoken_hash = \"$argon2id$x\"\n"),
    );
    assert_eq!(warnings(&load(&local).unwrap().core), Vec::<String>::new());
}
