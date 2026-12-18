//! Several irc sinks: routing by `targets` and `exclude`, per-sink level, live reload, duplicates.

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rustworld_log::IrcLogLine;
use rustworld_log::config::LogConfig;
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use tracing::Dispatch;

#[derive(serde::Deserialize)]
struct Root {
    logging: LogConfig,
}

/// Two irc sinks: `#ops` (sink 0, `ops_extra` in its table) and `#limits` (sink 1, `limits_extra`), both via
/// `ccontrol`, default level `trace`.
fn two_sinks(ops_extra: &str, limits_extra: &str) -> LogConfig {
    let src = format!(
        "[logging]\ndefault = \"trace\"\n\
         [[logging.sink]]\nkind = \"irc\"\nchannel = \"#ops\"\nvia = \"ccontrol\"\n{ops_extra}\n\
         [[logging.sink]]\nkind = \"irc\"\nchannel = \"#limits\"\nvia = \"ccontrol\"\n{limits_extra}\n"
    );
    toml::from_str::<Root>(&src).unwrap().logging
}

fn texts(rx: &mut Receiver<IrcLogLine>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(line) = rx.try_recv() {
        out.push(line.text);
    }
    out
}

/// Builds `cfg`, runs `f` under it and returns every irc sink's stream, in config order.
fn capture(cfg: &LogConfig, f: impl FnOnce()) -> Vec<Receiver<IrcLogLine>> {
    let (sub, handle) = rustworld_log::build(cfg).unwrap();
    let rxs = handle.irc_lines();
    tracing::subscriber::with_default(sub, f);
    rxs
}

#[test]
fn two_sinks_route_by_target_and_exclude() {
    let cfg = two_sinks(
        "targets = [\"module::ccontrol\"]\nexclude = [\"module::ccontrol::limits\"]",
        "targets = [\"module::ccontrol::limits\"]",
    );
    let mut rxs = capture(&cfg, || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::WARN, "op line");
        rustworld_log::runtime::emit_message(
            "module::ccontrol::limits",
            tracing::Level::WARN,
            "limit line",
        );
        rustworld_log::runtime::emit_message(
            "module::ccontrol::limitsx",
            tracing::Level::WARN,
            "not excluded",
        );
        rustworld_log::runtime::emit_message("module::other", tracing::Level::WARN, "elsewhere");
    });
    assert_eq!(rxs.len(), 2);
    let limits = texts(&mut rxs[1]);
    let ops = texts(&mut rxs[0]);
    assert_eq!(
        ops,
        vec![
            "[WARN] module::ccontrol: op line",
            "[WARN] module::ccontrol::limitsx: not excluded"
        ]
    );
    assert_eq!(limits, vec!["[WARN] module::ccontrol::limits: limit line"]);
}

#[test]
fn lines_carry_their_sinks_destination() {
    let mut rxs = capture(&two_sinks("", ""), || {
        tracing::warn!(target: "rustworld::core", "both");
    });
    let a = rxs[0].try_recv().unwrap();
    let b = rxs[1].try_recv().unwrap();
    assert_eq!((a.channel.as_str(), a.via.as_str()), ("#ops", "ccontrol"));
    assert_eq!(
        (b.channel.as_str(), b.via.as_str()),
        ("#limits", "ccontrol")
    );
}

#[test]
fn exclude_alone_forwards_everything_else() {
    let mut rxs = capture(&two_sinks("exclude = [\"module\"]", ""), || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::WARN, "m");
        tracing::warn!(target: "rustworld::core", "r");
    });
    assert_eq!(texts(&mut rxs[0]), vec!["[WARN] rustworld::core: r"]);
}

#[test]
fn per_sink_level_filters_each_sink() {
    let mut rxs = capture(&two_sinks("level = \"warn\"", "level = \"debug\""), || {
        tracing::debug!(target: "rustworld::core", "debug");
        tracing::info!(target: "rustworld::core", "info");
        tracing::warn!(target: "rustworld::core", "warn");
    });
    assert_eq!(texts(&mut rxs[0]), vec!["[WARN] rustworld::core: warn"]);
    assert_eq!(
        texts(&mut rxs[1]),
        vec![
            "[DEBUG] rustworld::core: debug",
            "[INFO] rustworld::core: info",
            "[WARN] rustworld::core: warn"
        ]
    );
}

#[test]
fn irc_sink_level_defaults_to_info() {
    let mut rxs = capture(&two_sinks("", ""), || {
        tracing::debug!(target: "rustworld::core", "debug");
        tracing::info!(target: "rustworld::core", "info");
    });
    assert_eq!(texts(&mut rxs[0]), vec!["[INFO] rustworld::core: info"]);
}

#[test]
fn reload_changes_exclude_and_level_live() {
    let cfg = two_sinks("", "");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut rxs = handle.irc_lines();
    let mut changed = cfg.clone();
    changed.sink[0].exclude = vec!["module::ccontrol".into()];
    changed.sink[1].level = Some("debug".into());
    tracing::subscriber::with_default(sub, || {
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::WARN, "before");
        tracing::debug!(target: "rustworld::core", "debug before");
        handle.reload(&changed).unwrap();
        rustworld_log::runtime::emit_message("module::ccontrol", tracing::Level::WARN, "after");
        tracing::debug!(target: "rustworld::core", "debug after");
    });
    assert_eq!(texts(&mut rxs[0]), vec!["[WARN] module::ccontrol: before"]);
    assert_eq!(
        texts(&mut rxs[1]),
        vec![
            "[WARN] module::ccontrol: before",
            "[WARN] module::ccontrol: after",
            "[DEBUG] rustworld::core: debug after"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn each_sink_has_its_own_rate_and_reload_changes_one() {
    let cfg = two_sinks(
        "rate = { lines = 1, per_secs = 10, burst = 1 }",
        "rate = { lines = 1, per_secs = 1, burst = 1 }",
    );
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pumps = handle.irc_pumps();
    assert_eq!(pumps.len(), 2);
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..3 {
            tracing::warn!(target: "rustworld::core", "line {i}");
        }
    });

    let start = Instant::now();
    let (ops, limits) = pumps.split_at_mut(1);
    let (ops, limits) = (&mut ops[0], &mut limits[0]);
    for i in 0..3u32 {
        let line = limits.next_line().await.unwrap();
        assert_eq!(line.channel, "#limits");
        assert_eq!(start.elapsed(), Duration::from_secs(i.into()));
    }
    // The ops sink kept its own bucket: its burst line is still there at once.
    let start = Instant::now();
    assert_eq!(ops.next_line().await.unwrap().channel, "#ops");
    assert_eq!(start.elapsed(), Duration::ZERO);

    let mut fast = cfg.clone();
    fast.sink[0].rate.per_secs = 1;
    handle.reload(&fast).unwrap();
    ops.next_line().await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn each_sink_counts_its_own_drops() {
    let cfg = two_sinks(
        "targets = [\"busy\"]\nrate = { lines = 1000, per_secs = 1, burst = 1000 }",
        "targets = [\"quiet\"]",
    );
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pumps = handle.irc_pumps();
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..260 {
            tracing::warn!(target: "busy", "line {i}");
        }
        tracing::warn!(target: "quiet", "one");
    });
    for _ in 0..256 {
        pumps[0].next_line().await.unwrap();
    }
    let report = pumps[0].next_line().await.unwrap();
    assert_eq!(report.channel, "#ops");
    assert_eq!(report.text, "[WARN] rustworld::log: 4 log lines dropped");

    assert_eq!(
        pumps[1].next_line().await.unwrap().text,
        "[WARN] quiet: one"
    );
    let next = tokio::time::timeout(Duration::from_secs(120), pumps[1].next_line()).await;
    assert!(next.is_err(), "the quiet sink dropped nothing: {next:?}");
}

#[test]
fn same_channel_different_via_is_allowed() {
    let mut cfg = two_sinks("", "");
    cfg.sink[1].channel = Some("#ops".into());
    cfg.sink[1].via = Some("other".into());
    assert!(cfg.validate().is_ok());
    cfg.sink[1].via = Some("ccontrol".into());
    assert!(matches!(
        cfg.validate(),
        Err(rustworld_log::LogError::DuplicateIrcSink { .. })
    ));
}

#[test]
fn reload_rejecting_a_duplicate_changes_nothing() {
    let cfg = two_sinks("", "");
    let (_sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut dup = cfg.clone();
    dup.sink[1].channel = Some("#ops".into());
    assert!(handle.reload(&dup).is_err());
}
