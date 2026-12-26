//! `rustworld grant` end to end: the grant for the shipped example config (with and without mod.ccontrol), JSON
//! output, warnings and errors, and the grant blocks the docs quote, which must match the command's output.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_rustworld");

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rw-grant-{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("modules")).unwrap();
    dir
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn examples() -> PathBuf {
    repo().join("examples")
}

fn grant(path: &Path, json: bool) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(["grant", "--config", path.to_str().unwrap()]);
    if json {
        cmd.arg("--json");
    }
    cmd.env_remove("RUSTWORLD_ALLOW_FAKE").output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The stdout of a successful `rustworld grant`.
fn granted(path: &Path) -> String {
    let out = grant(path, false);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    stdout(&out)
}

/// The example config's text with the mod.ccontrol entry uncommented.
fn with_ccontrol(text: &str) -> String {
    let mut inside = false;
    let mut out = String::new();
    for line in text.lines() {
        if line.starts_with("# --- end mod.ccontrol") {
            inside = false;
        } else if line.starts_with("# --- mod.ccontrol") {
            inside = true;
        } else if inside && let Some(rest) = line.strip_prefix("# ") {
            out.push_str(rest);
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// `text` with the `enabled` key of instance `instance`'s entry set to `on`.
fn set_enabled(text: &str, instance: &str, on: bool) -> String {
    let mut current = String::new();
    let mut out = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("instance = \"") {
            current = rest.split('"').next().unwrap_or("").to_owned();
        }
        if current == instance && line.starts_with("enabled = ") {
            out.push_str(&format!("enabled = {on}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// A copy of the example config (and its module files) with `edit` applied to `rustworld.toml`.
fn example_copy(name: &str, edit: impl FnOnce(&str) -> String) -> PathBuf {
    let dir = temp_dir(name);
    for module in [
        "debug",
        "s3test",
        "ccontrol",
        "cloner",
        "dronescan",
        "cservice",
    ] {
        let file = format!("modules/{module}.toml");
        std::fs::copy(examples().join(&file), dir.join(&file)).unwrap();
    }
    let text = std::fs::read_to_string(examples().join("rustworld.toml")).unwrap();
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, edit(&text)).unwrap();
    path
}

/// The example config with only `module` enabled.
fn only(module: &str) -> PathBuf {
    example_copy(module, |text| {
        let text = if module == "ccontrol" {
            with_ccontrol(text)
        } else {
            text.to_owned()
        };
        let text = set_enabled(&text, "debug", module == "debug");
        let text = set_enabled(&text, "s3test", module == "s3test");
        let text = set_enabled(&text, "cloner", module == "cloner");
        let text = set_enabled(&text, "dronescan", module == "dronescan");
        set_enabled(&text, "cservice", module == "cservice")
    })
}

fn parse(text: &str) -> (toml::Table, toml::Table) {
    let table: toml::Table = toml::from_str(text).unwrap();
    let service = table["service"].as_array().unwrap()[0]
        .as_table()
        .unwrap()
        .clone();
    (table, service)
}

fn strings(v: &toml::Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect()
}

#[test]
fn the_example_with_ccontrol_gets_the_union_of_both_modules() {
    let path = example_copy("cc", with_ccontrol);
    let text = granted(&path);
    let (table, service) = parse(&text);
    assert!(
        text.starts_with(
            "# RustWorld service member uworld.undernet.org (id 900): the grant its enabled modules need.\n"
        ),
        "{text}"
    );
    assert_eq!(service["member"].as_str(), Some("uworld.undernet.org"));
    assert_eq!(
        strings(&service["scopes"]),
        [
            "account.lookup",
            "broadcast",
            "channel.burst",
            "channel.clearmode",
            "channel.invite",
            "channel.kick",
            "channel.mode",
            "channel.opmode",
            "channel.topic",
            "gline",
            "jupe",
            "pseudo",
            "query.answer",
            "query.xquery",
            "server.notice",
            "user.opmode",
            "user.tls.fingerprint",
        ]
    );
    assert_eq!(strings(&service["nicks"]), ["A", "UWorld"]);
    assert_eq!(service["max_pseudo_users"].as_integer(), Some(2));
    assert_eq!(service["umodes"].as_str(), Some("oiwdk"));
    assert_eq!(strings(&service["oper_classes"]), ["oper"]);
    let check = &table["registration"]["check"].as_array().unwrap()[0];
    assert_eq!(check["name"].as_str(), Some("rustworld-ccontrol"));
    assert_eq!(check["server"].as_str(), Some("uworld.undernet.org"));
    assert_eq!(check["kind"].as_str(), Some("dronecheck"));
    // Each value says which module needs it.
    let line = |needle: &str| {
        text.lines()
            .find(|l| l.trim_start().starts_with(needle))
            .unwrap_or_else(|| panic!("no {needle} in {text}"))
            .to_owned()
    };
    assert!(line("\"server.notice\"").contains("# debug: "), "{text}");
    assert!(
        line("\"server.notice\"").contains("ccontrol: SAY -s"),
        "{text}"
    );
    assert!(
        line("\"channel.kick\"").contains("# ccontrol: KICK"),
        "{text}"
    );
    assert!(line("\"A\"").contains("ANNOUNCE"), "{text}");
    assert!(line("max_pseudo_users").contains("1 pseudo-user + 1 temporary user"));
}

#[test]
fn a_debug_only_config_needs_server_notice_only() {
    let text = granted(&examples().join("rustworld.toml"));
    let (table, service) = parse(&text);
    assert_eq!(strings(&service["scopes"]), ["server.notice"]);
    assert!(strings(&service["nicks"]).is_empty());
    assert_eq!(service["max_pseudo_users"].as_integer(), Some(1));
    assert_eq!(service["umodes"].as_str(), Some(""));
    assert!(service.get("oper_classes").is_none());
    assert!(table.get("registration").is_none());
}

#[test]
fn json_prints_the_same_grant() {
    let path = example_copy("json", with_ccontrol);
    let out = grant(&path, true);
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let (table, service) = parse(&granted(&path));
    assert_eq!(v["id"], 900);
    assert_eq!(v["service"]["member"], "uworld.undernet.org");
    let json_strings = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        json_strings(&v["service"]["scopes"]),
        strings(&service["scopes"])
    );
    assert_eq!(
        json_strings(&v["service"]["nicks"]),
        strings(&service["nicks"])
    );
    assert_eq!(v["service"]["max_pseudo_users"], 2);
    assert_eq!(v["service"]["umodes"], "oiwdk");
    assert_eq!(
        json_strings(&v["service"]["oper_classes"]),
        strings(&service["oper_classes"])
    );
    let check = &table["registration"]["check"].as_array().unwrap()[0];
    assert_eq!(
        v["registration_checks"][0]["name"].as_str(),
        check["name"].as_str()
    );
    assert_eq!(v["registration_checks"][0]["timeout_ms"], 5000);
    assert!(
        v["why"]["scopes"]["gline"][0]
            .as_str()
            .unwrap()
            .starts_with("ccontrol: ")
    );
    assert_eq!(v["warnings"], serde_json::json!([]));
}

#[test]
fn a_pseudo_users_o_is_granted_without_a_warning() {
    let path = example_copy("umode", |text| text.to_owned());
    let dir = path.parent().unwrap();
    std::fs::write(
        dir.join("modules/debug.toml"),
        "presence = \"pseudo\"\nnick = \"dbg\"\numodes = \"+iko\"\npermit_user = []\n",
    )
    .unwrap();
    let out = grant(&path, false);
    assert!(out.status.success(), "{}", stderr(&out));
    let (_, service) = parse(&stdout(&out));
    assert_eq!(service["umodes"].as_str(), Some("oik"));
    assert_eq!(strings(&service["nicks"]), ["dbg"]);
    let err = stderr(&out);
    assert!(!err.contains("warning"), "{err}");
}

/// An irc log sink via a module adds `server.notice`, saying why: its lines go out as server notices while that module
/// has no pseudo-user (always, for the stealth mod.debug). One via no enabled module adds nothing.
#[test]
fn an_irc_log_sink_needs_server_notice() {
    let path = only("cloner");
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "# [[logging.sink]]\n# kind = \"irc\"",
        "[[logging.sink]]\nkind = \"irc\"\nchannel = \"#rw-log\"\nvia = \"cloner\"\n[[logging.sink]]\nkind = \"irc\"\nchannel = \"#x\"\nvia = \"nosuch\"\n# [[logging.sink]]\n# kind = \"irc\"",
    );
    std::fs::write(&path, &text).unwrap();
    let out = granted(&path);
    let (_, service) = parse(&out);
    assert!(
        strings(&service["scopes"]).contains(&"server.notice"),
        "{out}"
    );
    let line = out
        .lines()
        .find(|l| l.contains("\"server.notice\""))
        .unwrap();
    assert!(
        line.contains("logging.sink[2]: log lines to #rw-log as server notices while cloner has no pseudo-user"),
        "{line}"
    );
    assert!(!out.contains("#x"), "{out}");
}

#[test]
fn a_config_error_exits_1() {
    let path = example_copy("bad", |text| {
        text.replace("[member]", "[member]\nbogus = 1")
    });
    let out = grant(&path, false);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).starts_with("error: "), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    let dir = temp_dir("missing");
    let out = grant(&dir.join("absent.toml"), false);
    assert_eq!(out.status.code(), Some(1));
}

/// The fenced block that follows `marker` in `doc`.
fn quoted_block(doc: &str, marker: &str) -> String {
    let text = std::fs::read_to_string(repo().join(doc)).unwrap();
    let start = text
        .find(marker)
        .unwrap_or_else(|| panic!("{doc} has no {marker}"));
    let rest = &text[start..];
    let open = rest.find("```toml\n").unwrap() + "```toml\n".len();
    let close = rest[open..].find("```").unwrap();
    rest[open..open + close].to_owned()
}

/// Every grant block the docs quote is the command's output for its config, so the docs cannot drift.
#[test]
fn the_docs_quote_the_commands_output() {
    let cases = [
        ("docs/mod/debug.md", "debug", only("debug")),
        ("docs/mod/s3test.md", "s3test", only("s3test")),
        ("docs/mod/ccontrol.md", "ccontrol", only("ccontrol")),
        ("docs/mod/cloner.md", "cloner", only("cloner")),
        ("docs/mod/dronescan.md", "dronescan", only("dronescan")),
        ("docs/mod/cservice.md", "cservice", only("cservice")),
        (
            "docs/operating.md",
            "debug+ccontrol",
            example_copy("ops", with_ccontrol),
        ),
    ];
    for (doc, name, config) in cases {
        let marker = format!("<!-- rustworld grant: {name} -->");
        let quoted = quoted_block(doc, &marker);
        let output = granted(&config);
        assert_eq!(
            quoted, output,
            "{doc}: the block after {marker} must be the output of `rustworld grant` for the example config \
             with {name} enabled:\n{output}"
        );
    }
}
