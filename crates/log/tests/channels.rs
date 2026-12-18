//! Log channels added at runtime (`LogHandle::add_channel`): routing, level cap, removal, duplicates, reloads.

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rustworld_log::channels::ChannelSpec;
use rustworld_log::config::{LogConfig, RateConfig};
use rustworld_log::irc_sink::IrcSinkPump;
use rustworld_log::{LogError, LogHandle};
use tracing::{Dispatch, Level};

#[derive(serde::Deserialize)]
struct Root {
    logging: LogConfig,
}

fn config(src: &str) -> LogConfig {
    toml::from_str::<Root>(&format!("[logging]\n{src}"))
        .unwrap()
        .logging
}

fn spec(channel: &str, targets: &[&str], exclude: &[&str], level: &str) -> ChannelSpec {
    ChannelSpec {
        channel: channel.into(),
        via: "ccontrol".into(),
        targets: targets.iter().map(|t| (*t).to_owned()).collect(),
        exclude: exclude.iter().map(|t| (*t).to_owned()).collect(),
        level: level.into(),
        rate: RateConfig::default(),
    }
}

fn build(cfg: &LogConfig) -> (Dispatch, LogHandle) {
    let (sub, handle) = rustworld_log::build(cfg).unwrap();
    (Dispatch::new(sub), handle)
}

fn emit(dispatch: &Dispatch, target: &str, level: Level, text: &str) {
    tracing::dispatcher::with_default(dispatch, || {
        rustworld_log::runtime::emit_message(target, level, text);
    });
}

/// Every line the pump has ready now (it is given a moment for each).
async fn drain(pump: &mut IrcSinkPump) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    while let Ok(Some(line)) =
        tokio::time::timeout(Duration::from_millis(50), pump.next_line()).await
    {
        out.push((line.channel, line.via, line.text));
    }
    out
}

#[tokio::test]
async fn a_channel_forwards_its_targets_minus_exclusions() {
    let (dispatch, handle) = build(&config("default = \"trace\""));
    let (_sink, mut pump) = handle
        .add_channel(spec(
            "#ops",
            &["module::ccontrol"],
            &["module::ccontrol::limits"],
            "info",
        ))
        .unwrap();
    emit(&dispatch, "module::ccontrol", Level::INFO, "op line");
    emit(
        &dispatch,
        "module::ccontrol::limits",
        Level::INFO,
        "limit line",
    );
    emit(&dispatch, "module::other", Level::INFO, "elsewhere");
    emit(&dispatch, "module::ccontrol", Level::DEBUG, "too verbose");
    assert_eq!(
        drain(&mut pump).await,
        vec![(
            "#ops".to_owned(),
            "ccontrol".to_owned(),
            "[INFO] module::ccontrol: op line".to_owned()
        )]
    );
}

#[tokio::test]
async fn the_config_levels_apply_and_follow_set_level() {
    let (dispatch, handle) = build(&config("default = \"warn\""));
    let (_sink, mut pump) = handle
        .add_channel(spec("#ops", &["module::ccontrol"], &[], "debug"))
        .unwrap();
    emit(
        &dispatch,
        "module::ccontrol",
        Level::INFO,
        "below the config level",
    );
    assert!(drain(&mut pump).await.is_empty());
    handle.set_level("module::ccontrol", "debug").unwrap();
    emit(&dispatch, "module::ccontrol", Level::DEBUG, "now passes");
    let lines = drain(&mut pump).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].2.ends_with("now passes"));
    handle.reload(&config("default = \"warn\"")).unwrap();
    emit(&dispatch, "module::ccontrol", Level::DEBUG, "back to warn");
    assert!(drain(&mut pump).await.is_empty());
}

#[tokio::test]
async fn dropping_the_sink_removes_the_channel() {
    let (dispatch, handle) = build(&config("default = \"info\""));
    let (sink, mut pump) = handle.add_channel(spec("#ops", &[], &[], "info")).unwrap();
    assert_eq!(handle.channels(), 1);
    drop(sink);
    assert_eq!(handle.channels(), 0);
    emit(&dispatch, "module::ccontrol", Level::INFO, "nobody listens");
    // The stream ends once the channel is gone.
    assert!(pump.next_line().await.is_none());
    // The destination is free again.
    assert!(handle.add_channel(spec("#ops", &[], &[], "info")).is_ok());
}

#[tokio::test]
async fn duplicate_destinations_are_refused() {
    let cfg =
        config("[[logging.sink]]\nkind = \"irc\"\nchannel = \"#static\"\nvia = \"ccontrol\"\n");
    let (_dispatch, handle) = build(&cfg);
    let err = handle
        .add_channel(spec("#static", &[], &[], "info"))
        .err()
        .unwrap();
    assert!(matches!(err, LogError::DuplicateIrcSink { .. }), "{err}");
    let _first = handle.add_channel(spec("#ops", &[], &[], "info")).unwrap();
    let err = handle
        .add_channel(spec("#ops", &[], &[], "info"))
        .err()
        .unwrap();
    assert!(matches!(err, LogError::DuplicateIrcSink { .. }), "{err}");
    // Another posting instance may use the channel.
    let mut other = spec("#ops", &[], &[], "info");
    other.via = "debug".into();
    assert!(handle.add_channel(other).is_ok());
}

#[tokio::test]
async fn bad_levels_and_rates_are_refused() {
    let (_dispatch, handle) = build(&LogConfig::default());
    let err = handle
        .add_channel(spec("#ops", &[], &[], "loud"))
        .err()
        .unwrap();
    assert!(matches!(err, LogError::BadLevel { .. }), "{err}");
    let mut bad = spec("#ops", &[], &[], "info");
    bad.rate.lines = 0;
    let err = handle.add_channel(bad).err().unwrap();
    assert!(matches!(err, LogError::BadRate { .. }), "{err}");
}

#[tokio::test]
async fn the_logger_never_forwards_its_own_records() {
    let (dispatch, handle) = build(&config("default = \"trace\""));
    let (_sink, mut pump) = handle.add_channel(spec("#ops", &[], &[], "trace")).unwrap();
    emit(
        &dispatch,
        "rustworld::log",
        Level::WARN,
        "about the sink itself",
    );
    emit(&dispatch, "rustworld::core", Level::WARN, "core line");
    let lines = drain(&mut pump).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].2.contains("core line"));
}
