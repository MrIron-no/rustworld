//! Logger core tests: config parsing, JSON file sink, runtime overrides and reload.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rustworld_log::config::{Format, LogConfig, Rotation, SinkKind};

/// The `[logging]` section of the example `rustworld.toml`.
const EXAMPLE: &str = r##"
[logging]
default = "info"
[logging.targets]                       # target = level
"rustworld::mesh" = "info"
"module::debug" = "debug"
[[logging.sink]]
kind = "console"                        # console | file | irc
format = "text"                         # text | json
level = "info"
[[logging.sink]]
kind = "file"
path = "/var/log/rustworld/rustworld.log"
format = "json"
rotation = "daily"                      # daily | hourly | never
level = "debug"
[[logging.sink]]
kind = "irc"
channel = "#rw-log"
via = "debug"                           # module instance whose pseudo-user posts (must be presence=pseudo and on the channel)
level = "warn"
targets = ["rustworld", "module"]       # target prefixes forwarded
rate = { lines = 5, per_secs = 2, burst = 10 }
"##;

#[derive(serde::Deserialize)]
struct Root {
    logging: LogConfig,
}

fn parse(src: &str) -> Result<LogConfig, toml::de::Error> {
    toml::from_str::<Root>(src).map(|r| r.logging)
}

/// A fresh, empty directory under the system temp dir.
fn temp_dir(name: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rustworld-log-test-{}-{}-{}",
        std::process::id(),
        name,
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// All lines of all files in `dir` (rolling appenders add a date suffix).
fn read_lines(dir: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        lines.extend(text.lines().map(str::to_owned));
    }
    lines
}

/// A config with one JSON file sink (no level cap) in `dir`.
fn file_config(dir: &Path, default: &str) -> LogConfig {
    parse(&format!(
        r#"
[logging]
default = "{default}"
[[logging.sink]]
kind = "file"
path = "{}"
format = "json"
rotation = "never"
"#,
        dir.join("rw.log").display()
    ))
    .unwrap()
}

#[test]
fn parses_example_logging_section() {
    let cfg = parse(EXAMPLE).unwrap();
    assert_eq!(cfg.default, "info");
    assert_eq!(cfg.targets.len(), 2);
    assert_eq!(cfg.targets["rustworld::mesh"], "info");
    assert_eq!(cfg.targets["module::debug"], "debug");
    assert_eq!(cfg.sink.len(), 3);

    let console = &cfg.sink[0];
    assert_eq!(console.kind, SinkKind::Console);
    assert_eq!(console.format, Format::Text);
    assert_eq!(console.level.as_deref(), Some("info"));

    let file = &cfg.sink[1];
    assert_eq!(file.kind, SinkKind::File);
    assert_eq!(
        file.path.as_deref(),
        Some(Path::new("/var/log/rustworld/rustworld.log"))
    );
    assert_eq!(file.format, Format::Json);
    assert_eq!(file.rotation, Rotation::Daily);
    assert_eq!(file.level.as_deref(), Some("debug"));

    let irc = &cfg.sink[2];
    assert_eq!(irc.kind, SinkKind::Irc);
    assert_eq!(irc.channel.as_deref(), Some("#rw-log"));
    assert_eq!(irc.via.as_deref(), Some("debug"));
    assert_eq!(irc.level.as_deref(), Some("warn"));
    assert_eq!(irc.targets, vec!["rustworld", "module"]);
    assert_eq!(irc.rate.lines, 5);
    assert_eq!(irc.rate.per_secs, 2);
    assert_eq!(irc.rate.burst, 10);
}

#[test]
fn defaults_are_info_and_one_console_text_sink() {
    let cfg = LogConfig::default();
    assert_eq!(cfg.default, "info");
    assert!(cfg.targets.is_empty());
    assert_eq!(cfg.sink.len(), 1);
    assert_eq!(cfg.sink[0].kind, SinkKind::Console);
    assert_eq!(cfg.sink[0].format, Format::Text);

    let cfg = parse("[logging]\n[[logging.sink]]\nkind = \"file\"\npath = \"x.log\"\n").unwrap();
    assert_eq!(cfg.default, "info");
    assert_eq!(cfg.sink[0].format, Format::Text);
    assert_eq!(cfg.sink[0].rotation, Rotation::Daily);
}

#[test]
fn unknown_keys_are_rejected() {
    assert!(parse("[logging]\ndefault = \"info\"\nbogus = 1\n").is_err());
    assert!(parse("[logging]\n[[logging.sink]]\nkind = \"console\"\nbogus = 1\n").is_err());
    assert!(
        parse("[logging]\n[[logging.sink]]\nkind = \"irc\"\nrate = { lines = 1, bogus = 2 }\n")
            .is_err()
    );
    assert!(parse("[logging]\n[[logging.sink]]\nkind = \"syslog\"\n").is_err());
    assert!(parse("[logging]\n[[logging.sink]]\nkind = \"file\"\nformat = \"xml\"\n").is_err());
}

#[test]
fn bad_level_is_an_error() {
    let cfg = LogConfig {
        default: "loud".into(),
        ..LogConfig::default()
    };
    assert!(rustworld_log::build(&cfg).is_err());

    let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    assert!(handle.set_level("module::debug", "loud").is_err());
}

#[test]
fn file_sink_writes_json_lines() {
    let dir = temp_dir("json");
    let (sub, handle) = rustworld_log::build(&file_config(&dir, "info")).unwrap();
    tracing::subscriber::with_default(sub, || {
        tracing::info!(target: "rustworld::core", "hello json");
    });
    drop(handle); // flushes the non-blocking writer

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let v: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(v["level"], "INFO");
    assert_eq!(v["target"], "rustworld::core");
    assert_eq!(v["fields"]["message"], "hello json");
}

#[test]
fn set_level_lets_trace_records_through() {
    let dir = temp_dir("set-level");
    let (sub, handle) = rustworld_log::build(&file_config(&dir, "info")).unwrap();
    tracing::subscriber::with_default(sub, || {
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::TRACE, "filtered");
        handle.set_level("module::debug", "trace").unwrap();
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::TRACE, "passes");
        rustworld_log::runtime::emit_message(
            "module::other",
            tracing::Level::TRACE,
            "still filtered",
        );
    });
    assert_eq!(handle.levels()["module::debug"], "trace");
    assert_eq!(handle.levels()[""], "info");
    drop(handle);

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("passes"));
}

#[test]
fn sink_level_caps_the_filter() {
    let dir = temp_dir("cap");
    let mut cfg = file_config(&dir, "trace");
    cfg.sink[0].level = Some("info".into());
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    tracing::subscriber::with_default(sub, || {
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::DEBUG, "capped");
        handle.set_level("module::debug", "trace").unwrap();
        rustworld_log::runtime::emit_message(
            "module::debug",
            tracing::Level::DEBUG,
            "still capped",
        );
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::INFO, "passes");
    });
    drop(handle);

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("passes"));
}

#[test]
fn reload_with_stricter_level_drops_debug() {
    let dir = temp_dir("reload");
    let cfg = file_config(&dir, "debug");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    tracing::subscriber::with_default(sub, || {
        tracing::debug!(target: "rustworld::core", "before");
        handle.set_level("rustworld::mesh", "trace").unwrap();
        let mut stricter = cfg.clone();
        stricter.default = "info".into();
        handle.reload(&stricter).unwrap();
        tracing::debug!(target: "rustworld::core", "after");
        tracing::info!(target: "rustworld::core", "info after");
    });
    // The reload dropped the runtime override.
    let levels = handle.levels();
    assert_eq!(levels.len(), 1, "{levels:?}");
    assert_eq!(levels[""], "info");
    drop(handle);

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("\"before\""));
    assert!(lines[1].contains("info after"));
}

#[test]
fn reload_with_changed_sink_set_warns() {
    let dir = temp_dir("sinkset");
    let cfg = file_config(&dir, "info");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    tracing::subscriber::with_default(sub, || {
        let mut changed = cfg.clone();
        changed.sink.push(LogConfig::default().sink[0].clone());
        handle.reload(&changed).unwrap();
    });
    drop(handle);

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let v: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(v["level"], "WARN");
    assert_eq!(v["target"], "rustworld::log");
    assert_eq!(v["fields"]["message"], "sink set changed; restart to apply");
}

#[test]
fn levels_reports_config_targets_and_default() {
    let cfg = parse(EXAMPLE).unwrap();
    let mut no_irc_no_file = cfg.clone();
    no_irc_no_file.sink.truncate(1);
    let (_sub, handle) = rustworld_log::build(&no_irc_no_file).unwrap();
    let levels = handle.levels();
    assert_eq!(levels.len(), 3);
    assert_eq!(levels[""], "info");
    assert_eq!(levels["rustworld::mesh"], "info");
    assert_eq!(levels["module::debug"], "debug");
}

#[test]
fn irc_sink_is_accepted_and_handle_is_cloneable() {
    let mut cfg = parse(EXAMPLE).unwrap();
    cfg.sink.remove(1); // no file under /var/log in tests
    let (_sub, handle) = rustworld_log::build(&cfg).unwrap();
    let other = handle.clone();
    assert!(!other.irc_lines().is_empty());
    assert!(handle.irc_lines().is_empty());
}

#[test]
fn file_sink_without_path_is_an_error() {
    let cfg = parse("[logging]\n[[logging.sink]]\nkind = \"file\"\n").unwrap();
    assert!(rustworld_log::build(&cfg).is_err());
}

/// A log file that cannot be created is an error that names the sink and says why once, also across the error
/// chain (as `{:#}` prints it).
#[test]
fn file_sink_open_error_says_why_once() {
    // A regular file where the log directory should be: the directory cannot be created.
    let dir = temp_dir("not-a-dir");
    std::fs::write(dir.join("file"), b"").unwrap();
    let cfg = file_config(&dir.join("file"), "info");
    let Err(e) = rustworld_log::build(&cfg) else {
        panic!("a log directory under a regular file builds");
    };
    let mut chain = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        chain.push_str(&format!(": {s}"));
        source = s.source();
    }
    assert!(chain.starts_with("file sink "), "{chain}");
    assert_eq!(chain.matches("os error").count(), 1, "{chain}");
}

/// A config with two JSON file sinks (no level caps), in `dir1` and `dir2`.
fn two_file_config(dir1: &Path, dir2: &Path, default: &str) -> LogConfig {
    parse(&format!(
        r#"
[logging]
default = "{default}"
[logging.targets]
"rustworld::mesh" = "warn"
[[logging.sink]]
kind = "file"
path = "{}"
format = "json"
rotation = "never"
[[logging.sink]]
kind = "file"
path = "{}"
format = "json"
rotation = "never"
"#,
        dir1.join("rw.log").display(),
        dir2.join("rw.log").display()
    ))
    .unwrap()
}

#[test]
fn failed_reload_changes_nothing() {
    let (dir1, dir2) = (temp_dir("atomic-1"), temp_dir("atomic-2"));
    let cfg = two_file_config(&dir1, &dir2, "debug");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    tracing::subscriber::with_default(sub, || {
        handle.set_level("module::debug", "trace").unwrap();
        let before = handle.levels();

        // Stricter default, but a bad level on the second sink only.
        let mut bad_second = cfg.clone();
        bad_second.default = "warn".into();
        bad_second.sink[1].level = Some("loud".into());
        assert!(handle.reload(&bad_second).is_err());

        let mut bad_default = cfg.clone();
        bad_default.default = "loud".into();
        assert!(handle.reload(&bad_default).is_err());

        let mut bad_target_level = cfg.clone();
        bad_target_level.default = "warn".into();
        bad_target_level
            .targets
            .insert("rustworld::core".into(), "loud".into());
        assert!(handle.reload(&bad_target_level).is_err());

        assert_eq!(handle.levels(), before);
        assert_eq!(handle.levels()["module::debug"], "trace");
        tracing::debug!(target: "rustworld::core", "debug still passes");
        rustworld_log::runtime::emit_message(
            "module::debug",
            tracing::Level::TRACE,
            "override still passes",
        );
        tracing::trace!(target: "rustworld::core", "trace filtered");
    });
    drop(handle);

    for dir in [&dir1, &dir2] {
        let lines = read_lines(dir);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("debug still passes"));
        assert!(lines[1].contains("override still passes"));
    }
}

#[test]
fn failed_set_level_changes_nothing() {
    let dir = temp_dir("set-level-atomic");
    let (sub, handle) = rustworld_log::build(&file_config(&dir, "info")).unwrap();
    tracing::subscriber::with_default(sub, || {
        handle.set_level("module::debug", "debug").unwrap();
        let before = handle.levels();

        assert!(handle.set_level("a=b", "trace").is_err());
        assert!(handle.set_level("module::debug", "loud").is_err());
        assert!(handle.set_level("", "loud").is_err());

        assert_eq!(handle.levels(), before);
        rustworld_log::runtime::emit_message(
            "module::debug",
            tracing::Level::DEBUG,
            "override kept",
        );
        rustworld_log::runtime::emit_message(
            "module::debug",
            tracing::Level::TRACE,
            "trace filtered",
        );
        tracing::debug!(target: "rustworld::core", "default kept");
    });
    drop(handle);

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("override kept"));
}

#[test]
fn reload_with_changed_format_warns() {
    let dir = temp_dir("format-change");
    let cfg = file_config(&dir, "info");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    tracing::subscriber::with_default(sub, || {
        let mut changed = cfg.clone();
        changed.sink[0].format = Format::Text;
        handle.reload(&changed).unwrap();
        let mut changed = cfg.clone();
        changed.sink[0].rotation = Rotation::Hourly;
        handle.reload(&changed).unwrap();
    });
    drop(handle);

    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in &lines {
        assert!(
            line.contains("sink set changed; restart to apply"),
            "{line}"
        );
    }
}

#[test]
fn validate_rejects_zero_rate() {
    for rate in [
        "{ lines = 0, per_secs = 2, burst = 10 }",
        "{ lines = 5, per_secs = 0, burst = 10 }",
        "{ lines = 5, per_secs = 2, burst = 0 }",
    ] {
        let cfg = parse(&format!(
            "[logging]\n[[logging.sink]]\nkind = \"irc\"\nchannel = \"#c\"\nvia = \"debug\"\nrate = {rate}\n"
        ))
        .unwrap();
        assert!(
            matches!(cfg.validate(), Err(rustworld_log::LogError::BadRate { .. })),
            "{rate}"
        );
        assert!(rustworld_log::build(&cfg).is_err(), "{rate}");
    }
    assert!(parse(EXAMPLE).unwrap().validate().is_ok());
}

#[test]
fn validate_rejects_bad_levels() {
    assert!(LogConfig::default().validate().is_ok());

    let cfg = LogConfig {
        default: "loud".into(),
        ..LogConfig::default()
    };
    assert!(matches!(
        cfg.validate(),
        Err(rustworld_log::LogError::BadLevel { .. })
    ));

    let mut cfg = LogConfig::default();
    cfg.targets.insert("module::debug".into(), "loud".into());
    assert!(cfg.validate().is_err());
    assert!(rustworld_log::build(&cfg).is_err());

    let mut cfg = LogConfig::default();
    cfg.sink[0].level = Some("loud".into());
    assert!(cfg.validate().is_err());
}

/// The read-only level view follows the handle's levels, overrides included.
#[test]
fn level_view_follows_the_handle() {
    let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    let view = handle.level_view();
    assert_eq!(view.levels(), handle.levels());
    handle.set_level("module::debug", "trace").unwrap();
    assert_eq!(
        view.levels().get("module::debug").map(String::as_str),
        Some("trace")
    );
}
