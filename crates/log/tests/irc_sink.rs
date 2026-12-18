//! IRC log sink tests: format, truncation, filtering, rate limit, overflow and take-once.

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

/// A config with one irc sink (`#rw-log` via `debug`), default level `trace`, plus `extra`
/// lines in the sink table.
fn irc_config(extra: &str) -> LogConfig {
    let src = format!(
        "[logging]\ndefault = \"trace\"\n[[logging.sink]]\nkind = \"irc\"\nchannel = \"#rw-log\"\n\
         via = \"debug\"\n{extra}\n"
    );
    toml::from_str::<Root>(&src).unwrap().logging
}

/// Builds `cfg`, runs `f` with it as the default subscriber and returns the irc line stream.
fn capture(cfg: &LogConfig, f: impl FnOnce()) -> Receiver<IrcLogLine> {
    let (sub, handle) = rustworld_log::build(cfg).unwrap();
    let rx = handle.irc_lines().pop().unwrap();
    tracing::subscriber::with_default(sub, f);
    rx
}

fn texts(mut rx: Receiver<IrcLogLine>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(line) = rx.try_recv() {
        out.push(line.text);
    }
    out
}

#[test]
fn formats_level_target_message_and_fields() {
    let mut rx = capture(&irc_config(""), || {
        tracing::warn!(target: "rustworld::core", user = "nick", count = 3, ok = true, "hello world");
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::ERROR, "plain");
    });
    assert_eq!(
        rx.try_recv().unwrap(),
        IrcLogLine {
            channel: "#rw-log".into(),
            via: "debug".into(),
            text: "[WARN] rustworld::core: hello world user=nick count=3 ok=true".into(),
        }
    );
    assert_eq!(rx.try_recv().unwrap().text, "[ERROR] module::debug: plain");
    assert!(rx.try_recv().is_err());
}

#[test]
fn truncates_to_400_bytes_at_a_char_boundary() {
    let header = "[WARN] rustworld::core: ";
    // "€" is 3 bytes and spans bytes 396..399; a cut at 397 (400 minus the 3-byte "…") would
    // split it, so the text is cut before it.
    let filler = "a".repeat(396 - header.len());
    let msg = format!("{filler}€tail that does not fit");
    let rx = capture(&irc_config(""), || {
        tracing::warn!(target: "rustworld::core", "{msg}");
    });
    let lines = texts(rx);
    assert_eq!(lines.len(), 1);
    let text = &lines[0];
    assert!(text.len() <= 400, "{} bytes", text.len());
    assert!(text.ends_with('…'));
    assert_eq!(*text, format!("{header}{filler}…"));
}

#[test]
fn keeps_a_line_of_exactly_400_bytes() {
    let header = "[WARN] rustworld::core: ";
    let msg = "b".repeat(400 - header.len());
    let rx = capture(&irc_config(""), || {
        tracing::warn!(target: "rustworld::core", "{msg}");
    });
    assert_eq!(texts(rx), vec![format!("{header}{msg}")]);
}

#[test]
fn filters_by_sink_level() {
    let rx = capture(&irc_config("level = \"warn\""), || {
        tracing::info!(target: "rustworld::core", "info");
        tracing::warn!(target: "rustworld::core", "warn");
        tracing::error!(target: "rustworld::core", "error");
    });
    assert_eq!(
        texts(rx),
        vec![
            "[WARN] rustworld::core: warn",
            "[ERROR] rustworld::core: error"
        ]
    );
}

#[test]
fn filters_by_target_prefix() {
    let rx = capture(&irc_config("targets = [\"rustworld\", \"module\"]"), || {
        tracing::warn!(target: "rustworld::core", "a");
        tracing::warn!(target: "other::thing", "b");
        rustworld_log::runtime::emit_message("module::debug::sql", tracing::Level::WARN, "c");
    });
    assert_eq!(
        texts(rx),
        vec!["[WARN] rustworld::core: a", "[WARN] module::debug::sql: c"]
    );
}

#[test]
fn empty_target_list_matches_all() {
    let rx = capture(&irc_config(""), || {
        tracing::warn!(target: "other::thing", "b");
    });
    assert_eq!(texts(rx), vec!["[WARN] other::thing: b"]);
}

#[test]
fn excludes_rustworld_log_targets() {
    let rx = capture(&irc_config("targets = [\"rustworld\"]"), || {
        tracing::error!(target: "rustworld::log", "about the logger");
        tracing::error!(target: "rustworld::log::irc", "about the irc sink");
        tracing::error!(target: "rustworld::core", "kept");
    });
    assert_eq!(texts(rx), vec!["[ERROR] rustworld::core: kept"]);
}

#[test]
fn reload_swaps_the_irc_filter() {
    let cfg = irc_config("");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let rx = handle.irc_lines().pop().unwrap();
    let mut quiet = cfg.clone();
    quiet.default = "error".into();
    tracing::subscriber::with_default(sub, || {
        tracing::warn!(target: "rustworld::core", "before");
        handle.reload(&quiet).unwrap();
        tracing::warn!(target: "rustworld::core", "after");
        tracing::error!(target: "rustworld::core", "error");
    });
    assert_eq!(
        texts(rx),
        vec![
            "[WARN] rustworld::core: before",
            "[ERROR] rustworld::core: error"
        ]
    );
}

#[test]
fn a_second_irc_sink_with_the_same_channel_and_via_is_rejected() {
    let mut cfg = irc_config("");
    cfg.sink.push(cfg.sink[0].clone());
    assert!(matches!(
        cfg.validate(),
        Err(rustworld_log::LogError::DuplicateIrcSink { .. })
    ));
    assert!(rustworld_log::build(&cfg).is_err());
}

#[test]
fn irc_lines_is_taken_once() {
    let (_sub, handle) = rustworld_log::build(&irc_config("")).unwrap();
    let other = handle.clone();
    assert!(!other.irc_lines().is_empty());
    assert!(handle.irc_lines().is_empty());
    assert!(handle.irc_pumps().is_empty());
}

#[test]
fn irc_pump_is_taken_once() {
    let (_sub, handle) = rustworld_log::build(&irc_config("")).unwrap();
    assert_eq!(handle.irc_pumps().len(), 1);
    assert!(handle.irc_pumps().is_empty());
    assert!(handle.irc_lines().is_empty());
}

#[test]
fn no_irc_sink_means_no_lines() {
    let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    assert!(handle.irc_lines().is_empty());
    assert!(handle.irc_pumps().is_empty());
}

#[tokio::test(start_paused = true)]
async fn limiter_allows_burst_then_lines_per_per_secs() {
    let cfg = irc_config("rate = { lines = 5, per_secs = 2, burst = 10 }");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pump = handle.irc_pumps().pop().unwrap();
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..20 {
            tracing::warn!(target: "rustworld::core", "line {i}");
        }
    });

    let start = Instant::now();
    for i in 0..10 {
        let line = pump.next_line().await.unwrap();
        assert_eq!(line.text, format!("[WARN] rustworld::core: line {i}"));
        assert_eq!(start.elapsed(), Duration::ZERO, "burst line {i}");
    }
    // Then 5 lines per 2 s: one every 400 ms.
    for i in 10..20 {
        let line = pump.next_line().await.unwrap();
        assert_eq!(line.text, format!("[WARN] rustworld::core: line {i}"));
        let expected = Duration::from_millis(400) * (i - 9);
        assert_eq!(start.elapsed(), expected, "line {i}");
    }
}

#[tokio::test(start_paused = true)]
async fn overflow_counts_drops_and_reports_them_after_60s() {
    let cfg = irc_config("rate = { lines = 1000, per_secs = 1, burst = 1000 }");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pump = handle.irc_pumps().pop().unwrap();
    // Keep the subscriber (and so the sender) alive for the whole test.
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..300 {
            tracing::warn!(target: "rustworld::core", "line {i}");
        }
    });

    let start = Instant::now();
    for i in 0..256 {
        let line = pump.next_line().await.unwrap();
        assert_eq!(line.text, format!("[WARN] rustworld::core: line {i}"));
    }
    assert_eq!(start.elapsed(), Duration::ZERO);

    let report = pump.next_line().await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(60));
    assert_eq!(
        report,
        IrcLogLine {
            channel: "#rw-log".into(),
            via: "debug".into(),
            text: "[WARN] rustworld::log: 44 log lines dropped".into(),
        }
    );

    // The report resets its own counter, not the running totals of the stats.
    let stats = handle.stats();
    assert_eq!((stats.irc_dropped, stats.irc_sent), (44, 257));

    // The counter was reset: no further report while nothing is dropped.
    let next = tokio::time::timeout(Duration::from_secs(150), pump.next_line()).await;
    assert!(next.is_err(), "unexpected line {next:?}");
    assert_eq!(handle.stats().irc_dropped, 44);

    // New lines still flow.
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::warn!(target: "rustworld::core", "later");
    });
    assert_eq!(
        pump.next_line().await.unwrap().text,
        "[WARN] rustworld::core: later"
    );
}

const FORMATTING: &str = "\x02bold\x03,4color\x0f\x16rev\x1ditalic\x1funder";

fn assert_clean(text: &str) {
    assert!(
        !text.contains(['\r', '\n', '\0']),
        "CR, LF or NUL in {text:?}"
    );
    assert!(
        !text
            .chars()
            .any(|c| (c < ' ' && !"\x02\x03\x0f\x16\x1d\x1f".contains(c)) || c == '\x7f'),
        "control character in {text:?}"
    );
}

#[test]
fn sanitizes_control_characters_in_the_message() {
    let evil = "a\r\nPRIVMSG #x :evil\0";
    let rx = capture(&irc_config(""), || {
        tracing::warn!(target: "rustworld::core", "{evil}\x07\x1b\x7f{FORMATTING}");
    });
    let lines = texts(rx);
    assert_eq!(lines.len(), 1);
    assert_clean(&lines[0]);
    assert_eq!(
        lines[0],
        format!("[WARN] rustworld::core: a  PRIVMSG #x :evil    {FORMATTING}")
    );
}

#[test]
fn sanitizes_control_characters_in_fields() {
    let evil = "a\r\nPRIVMSG #x :evil\0";
    let rx = capture(&irc_config(""), || {
        tracing::warn!(
            target: "rustworld::core",
            shown = %evil,
            raw = evil,
            fmt = FORMATTING,
            "msg"
        );
    });
    let lines = texts(rx);
    assert_eq!(lines.len(), 1);
    assert_clean(&lines[0]);
    assert_eq!(
        lines[0],
        format!(
            "[WARN] rustworld::core: msg shown=a  PRIVMSG #x :evil  raw=a  PRIVMSG #x :evil  \
             fmt={FORMATTING}"
        )
    );
}

#[test]
fn target_prefixes_match_at_path_boundaries() {
    let rx = capture(
        &irc_config("targets = [\"rust\", \"module::debug\"]"),
        || {
            tracing::warn!(target: "rustworld::core", "not rust");
            tracing::warn!(target: "rust", "exact");
            tracing::warn!(target: "rust::x", "child");
            rustworld_log::runtime::emit_message(
                "module::debugger",
                tracing::Level::WARN,
                "not debug",
            );
            rustworld_log::runtime::emit_message("module::debug::sql", tracing::Level::WARN, "sql");
        },
    );
    assert_eq!(
        texts(rx),
        vec![
            "[WARN] rust: exact",
            "[WARN] rust::x: child",
            "[WARN] module::debug::sql: sql"
        ]
    );
}

#[test]
fn self_exclusion_is_boundary_aware() {
    let rx = capture(&irc_config(""), || {
        tracing::warn!(target: "rustworld::log", "self");
        tracing::warn!(target: "rustworld::log::irc", "self child");
        tracing::warn!(target: "rustworld::logger", "other");
    });
    assert_eq!(texts(rx), vec!["[WARN] rustworld::logger: other"]);
}

#[test]
fn rate_above_1000_lines_per_second_is_rejected() {
    let ok = irc_config("rate = { lines = 2000, per_secs = 2, burst = 1 }");
    assert!(ok.validate().is_ok());
    let bad = irc_config("rate = { lines = 2001, per_secs = 2, burst = 1 }");
    assert!(matches!(
        bad.validate(),
        Err(rustworld_log::LogError::BadRate { field: "lines", .. })
    ));
    assert!(rustworld_log::build(&bad).is_err());
    let huge = irc_config("rate = { lines = 4294967295, per_secs = 1, burst = 1 }");
    assert!(huge.validate().is_err());
}

#[tokio::test(start_paused = true)]
async fn odd_rate_spaces_lines_without_drift() {
    // 3 lines per 2 s: a period of 666.666666 ms that is not a whole number of milliseconds.
    let cfg = irc_config("rate = { lines = 3, per_secs = 2, burst = 2 }");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pump = handle.irc_pumps().pop().unwrap();
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..32 {
            tracing::warn!(target: "rustworld::core", "line {i}");
        }
    });

    let period = Duration::from_secs(2) / 3;
    let start = Instant::now();
    for i in 0..32u32 {
        let line = pump.next_line().await.unwrap();
        assert_eq!(line.text, format!("[WARN] rustworld::core: line {i}"));
        let elapsed = start.elapsed();
        // The burst of 2 at once, then one line per period.
        let expected = period * i.saturating_sub(1);
        // The timer rounds deadlines up to whole milliseconds, so a line may come a little
        // late, but the lateness never accumulates: line 31 comes at 20 s.
        assert!(
            elapsed >= expected && elapsed <= expected + Duration::from_millis(1),
            "line {i} at {elapsed:?}, expected {expected:?}"
        );
    }
}

#[test]
fn reload_narrowing_targets_stops_forwarding() {
    let cfg = irc_config("targets = [\"rustworld\", \"module\"]");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let rx = handle.irc_lines().pop().unwrap();
    let mut narrow = cfg.clone();
    narrow.sink[0].targets = vec!["rustworld".into()];
    tracing::subscriber::with_default(sub, || {
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::WARN, "before");
        handle.reload(&narrow).unwrap();
        rustworld_log::runtime::emit_message("module::debug", tracing::Level::WARN, "after");
        tracing::warn!(target: "rustworld::core", "kept");
    });
    assert_eq!(
        texts(rx),
        vec![
            "[WARN] module::debug: before",
            "[WARN] rustworld::core: kept"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn reload_changing_the_rate_takes_effect() {
    let cfg = irc_config("rate = { lines = 1, per_secs = 10, burst = 1 }");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pump = handle.irc_pumps().pop().unwrap();
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..3 {
            tracing::warn!(target: "rustworld::core", "line {i}");
        }
    });

    let start = Instant::now();
    assert_eq!(
        pump.next_line().await.unwrap().text,
        "[WARN] rustworld::core: line 0"
    );
    assert_eq!(start.elapsed(), Duration::ZERO);

    let mut fast = cfg.clone();
    fast.sink[0].rate.lines = 10;
    fast.sink[0].rate.per_secs = 1;
    handle.reload(&fast).unwrap();

    assert_eq!(
        pump.next_line().await.unwrap().text,
        "[WARN] rustworld::core: line 1"
    );
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    assert_eq!(
        pump.next_line().await.unwrap().text,
        "[WARN] rustworld::core: line 2"
    );
    assert_eq!(start.elapsed(), Duration::from_millis(200));
}

#[tokio::test(start_paused = true)]
async fn next_line_is_cancel_safe_while_rate_limited() {
    let cfg = irc_config("rate = { lines = 1, per_secs = 10, burst = 1 }");
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    let mut pump = handle.irc_pumps().pop().unwrap();
    let dispatch = Dispatch::new(sub);
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::warn!(target: "rustworld::core", "line 0");
        tracing::warn!(target: "rustworld::core", "line 1");
    });

    let start = Instant::now();
    assert_eq!(
        pump.next_line().await.unwrap().text,
        "[WARN] rustworld::core: line 0"
    );
    // Line 1 is received, then parked waiting for a token; the timeout drops the future.
    let cut = tokio::time::timeout(Duration::from_secs(1), pump.next_line()).await;
    assert!(cut.is_err(), "unexpected line {cut:?}");

    assert_eq!(
        pump.next_line().await.unwrap().text,
        "[WARN] rustworld::core: line 1"
    );
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    // Nothing else is queued: the parked line was yielded once, not duplicated.
    let next = tokio::time::timeout(Duration::from_secs(30), pump.next_line()).await;
    assert!(next.is_err(), "unexpected line {next:?}");
}
