//! The binary knows mod.ccontrol: `check-config` builds a ccontrol instance from its config, and the shipped example
//! config is valid with its commented mod.ccontrol blocks turned on.
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

/// The lines that open and close a commented mod.ccontrol block in the example config.
const BEGIN: &str = "# --- mod.ccontrol";
const END: &str = "# --- end mod.ccontrol";

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-cc-{name}-{}-{}",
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

/// `text` with every mod.ccontrol block uncommented: inside the markers, `# ` is taken off the start of each line;
/// `## ` lines are prose and stay comments.
fn uncomment_ccontrol(text: &str) -> String {
    let mut inside = false;
    let mut blocks = 0;
    let mut out = String::new();
    for line in text.lines() {
        if line.starts_with(END) {
            inside = false;
        } else if line.starts_with(BEGIN) {
            inside = true;
            blocks += 1;
        } else if inside && let Some(rest) = line.strip_prefix("# ") {
            out.push_str(rest);
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    assert!(!inside, "a mod.ccontrol block is not closed");
    // The [[module]] entry: everything else is in the module's own file.
    assert_eq!(blocks, 1, "mod.ccontrol blocks in the example");
    out
}

/// A minimal core config with one ccontrol instance whose file is `module`.
fn write_minimal(module: &str, kind: &str) -> PathBuf {
    let dir = temp_dir("minimal");
    std::fs::write(dir.join("modules/ccontrol.toml"), module).unwrap();
    let core = format!(
        r#"[member]
name = "uworld.undernet.org"
id = 900
cert = "member.crt"
key = "member.key"
network_config = "network.toml"
backend = "fake"

[api]
bind = "127.0.0.1:1"

[upgrade]
max_freeze_ms = 500

[[module]]
instance = "ccontrol"
kind = "{kind}"
config = "modules/ccontrol.toml"
"#
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core).unwrap();
    path
}

const MODULE: &str = r##"nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"

[core.database]
url = "postgres://rustworld@localhost/ccontrol"
"##;

#[test]
fn check_config_accepts_a_ccontrol_instance() {
    let out = check_config(&write_minimal(MODULE, "ccontrol"));
    assert!(out.status.success(), "stderr: {}", stderr(&out));
}

#[test]
fn check_config_validates_the_ccontrol_file() {
    // The instance is built from its file, so the module's own checks apply: a msgchan that is no channel name.
    let module = MODULE.replace("msgchan = \"#opers\"", "msgchan = \"elsewhere\"");
    let out = check_config(&write_minimal(&module, "ccontrol"));
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("msgchan"), "stderr: {}", stderr(&out));
}

#[test]
fn check_config_warns_about_an_override_of_an_undeclared_log_channel() {
    // #Opers is msgchan in another case; #opres is a typo.
    let module = format!(
        "{MODULE}[core.log.channel.\"#Opers\"]\nlevel = \"warn\"\n[core.log.channel.\"#opres\"]\nlevel = \"warn\"\n"
    );
    let out = check_config(&write_minimal(&module, "ccontrol"));
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let warnings: Vec<_> = stderr(&out)
        .lines()
        .filter(|l| l.contains("core.log.channel"))
        .map(str::to_owned)
        .collect();
    assert_eq!(warnings.len(), 1, "stderr: {}", stderr(&out));
    assert!(
        warnings[0].contains("modules/ccontrol.toml")
            && warnings[0].contains("core.log.channel.\"#opres\""),
        "{warnings:?}"
    );
}

#[test]
fn check_config_rejects_an_unknown_kind() {
    let out = check_config(&write_minimal(MODULE, "nosuchkind"));
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("nosuchkind"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn the_example_is_valid_with_ccontrol_enabled() {
    let dir = temp_dir("example");
    let text = std::fs::read_to_string(examples().join("rustworld.toml")).unwrap();
    // The example keeps its log and network cache in /var/lib/rustworld, which check-config probes: point them at the
    // test's directory.
    let enabled = uncomment_ccontrol(&text)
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
    assert!(enabled.lines().any(|l| l == "kind = \"ccontrol\""));
    std::fs::write(dir.join("rustworld.toml"), enabled).unwrap();
    for file in ["debug.toml", "s3test.toml", "ccontrol.toml"] {
        std::fs::copy(
            examples().join("modules").join(file),
            dir.join("modules").join(file),
        )
        .unwrap();
    }
    // Both hold a database URL: readable by the owner only, as a deployment's should be.
    for file in ["rustworld.toml", "modules/ccontrol.toml"] {
        std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let out = check_config(&dir.join("rustworld.toml"));
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        !stderr(&out).contains("warning:"),
        "stderr: {}",
        stderr(&out)
    );
}

/// An irc sink that posts a channel ccontrol declares itself, via ccontrol, is warned about.
#[test]
fn check_config_warns_about_a_sink_duplicating_a_module_log_channel() {
    let path = write_minimal(MODULE, "ccontrol");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "[api]\n",
            "[logging]\n[[logging.sink]]\nkind = \"irc\"\nchannel = \"#opers\"\nvia = \"ccontrol\"\n\
             [[logging.sink]]\nkind = \"irc\"\nchannel = \"#elsewhere\"\nvia = \"ccontrol\"\n\n[api]\n",
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(
            "warning: logging.sink[0]: module ccontrol posts its log channel #opers itself"
        ),
        "stderr: {err}"
    );
    assert!(!err.contains("logging.sink[1]"), "stderr: {err}");
}

/// An irc sink whose `via` is no enabled module is warned about: it can never post. One via a stealth module is not:
/// its lines go out as server notices.
#[test]
fn check_config_warns_about_an_irc_sink_that_cannot_post() {
    let path = write_minimal(MODULE, "ccontrol");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "[api]\n",
            "[logging]\n[[logging.sink]]\nkind = \"irc\"\nchannel = \"#log\"\nvia = \"nosuch\"\n\n[api]\n",
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("warning: logging.sink[0]: via = \"nosuch\" is not an enabled module"),
        "stderr: {err}"
    );

    // A stealth module (mod.debug, here under the instance name the helper uses) has no pseudo-user: no warning.
    let stealth = "presence = \"stealth\"\nstealth_names = [\"debug\"]\npermit_user = []\n";
    let path = write_minimal(stealth, "debug");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "[api]\n",
            "[logging]\n[[logging.sink]]\nkind = \"irc\"\nchannel = \"#log\"\nvia = \"ccontrol\"\n\n[api]\n",
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(!err.contains("logging.sink[0]"), "stderr: {err}");
}

/// A file sink whose directory cannot be created fails check-config; a relative path is warned.
#[test]
fn check_config_checks_file_sinks() {
    let path = write_minimal(MODULE, "ccontrol");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path.parent().unwrap().join("not-a-dir"), b"").unwrap();
    let missing = path.parent().unwrap().join("not-a-dir/rw.log");
    std::fs::write(
        &path,
        text.replace(
            "[api]\n",
            &format!(
                "[logging]\n[[logging.sink]]\nkind = \"file\"\npath = \"{}\"\n\n[api]\n",
                missing.display()
            ),
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("is not a directory"),
        "stderr: {}",
        stderr(&out)
    );

    std::fs::write(
        &path,
        text.replace(
            "[api]\n",
            "[logging]\n[[logging.sink]]\nkind = \"file\"\npath = \"rw.log\"\n\n[api]\n",
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("a relative path is resolved"),
        "stderr: {}",
        stderr(&out)
    );
}

/// The old shape, with the database and log channels in rustworld.toml, still loads, with a warning for each old
/// key.
#[test]
fn the_old_shape_still_loads_with_warnings() {
    let module = MODULE.replace(
        "\n[core.database]\nurl = \"postgres://rustworld@localhost/ccontrol\"\n",
        "database = \"ccontrol\"\n",
    );
    let path = write_minimal(&module, "ccontrol");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "[api]\n",
            "[database.ccontrol]\nurl = \"postgres://rustworld@localhost/ccontrol\"\n\n[api]\n",
        )
        .replace(
            "config = \"modules/ccontrol.toml\"\n",
            "config = \"modules/ccontrol.toml\"\ndatabases = [\"ccontrol\"]\ntemp_nicks = [\"A\"]\nscopes = [\"pseudo\"]\n",
        ),
    )
    .unwrap();
    let out = check_config(&path);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    for key in ["`databases`", "`temp_nicks`", "`scopes`"] {
        assert!(err.contains(key), "{key}: {err}");
    }
}

#[test]
fn the_example_ccontrol_file_is_valid() {
    let module = std::fs::read_to_string(examples().join("modules/ccontrol.toml")).unwrap();
    let out = check_config(&write_minimal(&module, "ccontrol"));
    assert!(out.status.success(), "stderr: {}", stderr(&out));
}

#[test]
fn the_example_oper_classes_are_valid_when_uncommented() {
    let module = std::fs::read_to_string(examples().join("modules/ccontrol.toml")).unwrap();
    let mut inside = false;
    let mut out = String::new();
    for line in module.lines() {
        if line == "# [oper_classes]" {
            inside = true;
        }
        match line.strip_prefix("# ") {
            Some(rest) if inside => out.push_str(rest),
            _ => {
                inside = false;
                out.push_str(line);
            }
        }
        out.push('\n');
    }
    assert!(out.contains("\n[oper_classes]\n"), "{out}");
    assert!(out.contains("\ncoder = \"admin\"\n"), "{out}");
    let out = check_config(&write_minimal(&out, "ccontrol"));
    assert!(out.status.success(), "stderr: {}", stderr(&out));
}
