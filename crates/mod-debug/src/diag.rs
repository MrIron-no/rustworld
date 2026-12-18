//! LOGLEVEL, DBSTATUS and STATUS commands: the pure formatters [`loglevel_lines`], [`dbstatus_lines`] and
//! [`status_lines`], and the handlers the dispatch table registers.
//!
//! Everything here is display-only. DBSTATUS shows pool health from [`DbStatus`], which carries no connection string
//! or password; LOGLEVEL changes a runtime level only, never the config file.

use std::collections::BTreeMap;
use std::time::Duration;

use rustworld_core::CoreStatus;
use rustworld_core::ModuleState;
use rustworld_db::DbStatus;
use rustworld_util::text::{sanitize, split_lines};
use rustworld_util::time::format_duration;

use crate::commands::{CommandCtx, Reply, send_reply};

/// How long STATUS waits for the core's answer.
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(10);

/// How the default level's target (`""` in `rustworld_log::LogHandle::levels`) is shown, and may be named.
pub const DEFAULT_TARGET: &str = "(default)";

/// `<target> = <level>` per entry, in target order; the `""` default shown as [`DEFAULT_TARGET`].
pub fn loglevel_lines(levels: &BTreeMap<String, String>) -> Vec<String> {
    split_lines(
        levels
            .iter()
            .map(|(target, level)| {
                let target = if target.is_empty() {
                    DEFAULT_TARGET.to_owned()
                } else {
                    sanitize(target)
                };
                format!("{target} = {}", sanitize(level))
            })
            .collect(),
    )
}

/// `<name> size <s> idle <i> <healthy|UNHEALTHY> latency <n>ms|- [<last_error>]` per pool, or
/// `No databases configured`.
pub fn dbstatus_lines(pools: &[DbStatus]) -> Vec<String> {
    if pools.is_empty() {
        return vec!["No databases configured".to_owned()];
    }
    split_lines(
        pools
            .iter()
            .map(|p| {
                let mut line = format!(
                    "{} size {} idle {} {} latency {}",
                    sanitize(&p.name),
                    p.size,
                    p.idle,
                    if p.healthy { "healthy" } else { "UNHEALTHY" },
                    p.latency_ms
                        .map_or_else(|| "-".to_owned(), |ms| format!("{ms}ms")),
                );
                if let Some(err) = p.last_error.as_deref().filter(|e| !e.is_empty()) {
                    line.push(' ');
                    line.push_str(&sanitize(err));
                }
                line
            })
            .collect(),
    )
}

/// The STATUS reply: the member line, the state sequence number and the final frontier (diagnostic: the core follows
/// the live state), then one line per module in load order.
pub fn status_lines(status: &CoreStatus) -> Vec<String> {
    let mut out = vec![
        format!(
            "Member {} linked {} ready {} uptime {}",
            sanitize(&status.member),
            yes_no(status.linked),
            yes_no(status.ready),
            format_duration(Duration::from_secs(status.uptime_secs)),
        ),
        format!(
            "State seq {} final frontier {}",
            status
                .seq
                .map_or_else(|| "none".to_owned(), |s| s.0.to_string()),
            status
                .final_frontier
                .map_or_else(|| "none".to_owned(), |f| format!("{f:?}"))
        ),
    ];
    out.extend(status.modules.iter().map(|m| {
        format!(
            "{} {} {} inbox {}/{} dropped {} resyncs {}",
            sanitize(&m.instance),
            sanitize(&m.kind),
            state_name(m.state),
            m.inbox_len,
            m.inbox_cap,
            m.dropped,
            m.resyncs
        )
    }));
    split_lines(out)
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn state_name(s: ModuleState) -> &'static str {
    match s {
        ModuleState::Running => "Running",
        ModuleState::Stopping => "Stopping",
        ModuleState::Failed => "Failed",
        ModuleState::Unloaded => "Unloaded",
    }
}

/// `LOGLEVEL`: every effective level. `LOGLEVEL <target> <level>`: sets a runtime level (not saved; the next rehash
/// drops it); needs the control grant. `(default)` names the default level.
pub fn loglevel(cx: &CommandCtx<'_>) -> Reply {
    let Some(levels) = cx.ctx.log_levels() else {
        return vec!["LOGLEVEL not available".to_owned()];
    };
    match cx.args {
        [] => loglevel_lines(&levels.levels()),
        [target, level] => {
            // The full log handle comes only with the control grant.
            let Some(log) = cx.ctx.logging() else {
                return vec!["LOGLEVEL not permitted: module has no control grant".to_owned()];
            };
            let key = if *target == DEFAULT_TARGET {
                ""
            } else {
                target
            };
            match log.set_level(key, level) {
                Ok(()) => {
                    tracing::info!(instance = %cx.ctx.instance(), "LOGLEVEL {target} {level} by {}", cx.account);
                    vec![format!(
                        "Log level {} = {} (not saved)",
                        sanitize(target),
                        level.to_ascii_lowercase()
                    )]
                }
                Err(e) => vec![format!("LOGLEVEL failed: {}", sanitize(&e.to_string()))],
            }
        }
        _ => vec!["Usage: LOGLEVEL [<target> <level>]".to_owned()],
    }
}

/// `DBSTATUS`: health of every database pool (see [`dbstatus_lines`]). Needs the control grant to see the pools
/// ([`rustworld_core::Ctx::db_status`]); without it, there are none to show.
pub fn dbstatus(cx: &CommandCtx<'_>) -> Reply {
    dbstatus_lines(&cx.ctx.db_status())
}

/// `STATUS`: the core's status (see [`status_lines`]), answered from a spawned task so `handle` does not wait.
pub fn status(cx: &CommandCtx<'_>) -> Reply {
    let Some(control) = cx.ctx.control() else {
        return vec!["STATUS not permitted: module has no control grant".to_owned()];
    };
    let ctx = cx.ctx.clone();
    let msg = cx.msg.clone();
    tokio::spawn(async move {
        let lines = match tokio::time::timeout(STATUS_TIMEOUT, control.status()).await {
            Ok(Ok(status)) => status_lines(&status),
            Ok(Err(e)) => vec![format!("STATUS failed: {e}")],
            Err(_) => vec!["STATUS failed: timed out".to_owned()],
        };
        for line in &lines {
            send_reply(&ctx, &msg, line);
        }
    });
    Vec::new()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use ircu3_core::hlc::Stamp;
    use rustworld_core::{
        ControlRequest, Ctx, CtxParts, HostRequest, ModuleStatus, Scope, StateSeq,
    };
    use rustworld_log::config::LogConfig;
    use rustworld_mesh::{Action, InboundMessage, InboundTarget, MessageId, MsgKind, SessionId};
    use tokio::sync::mpsc;

    use super::*;
    use crate::commands::{Shared, dispatch, table};

    fn pool(name: &str, healthy: bool, latency: Option<u64>, err: Option<&str>) -> DbStatus {
        DbStatus {
            name: name.to_owned(),
            size: 3,
            idle: 2,
            healthy,
            last_error: err.map(str::to_owned),
            latency_ms: latency,
        }
    }

    #[test]
    fn dbstatus_formats() {
        assert_eq!(dbstatus_lines(&[]), vec!["No databases configured"]);
        assert_eq!(
            dbstatus_lines(&[
                pool("main", true, Some(4), None),
                pool("stats", false, None, Some("connection refused\r\n")),
            ]),
            vec![
                "main size 3 idle 2 healthy latency 4ms",
                "stats size 3 idle 2 UNHEALTHY latency - connection refused  ",
            ]
        );
    }

    #[test]
    fn loglevel_list_shows_the_default() {
        let levels = BTreeMap::from([
            (String::new(), "info".to_owned()),
            ("module::debug".to_owned(), "trace".to_owned()),
        ]);
        assert_eq!(
            loglevel_lines(&levels),
            vec!["(default) = info", "module::debug = trace"]
        );
    }

    fn core_status() -> CoreStatus {
        let module = |instance: &str, state, len, dropped, resyncs| ModuleStatus {
            instance: instance.to_owned(),
            kind: "debug".to_owned(),
            state,
            inbox_len: len,
            inbox_cap: 256,
            dropped,
            resyncs,
            skipped: 0,
            pseudo: None,
            log_dropped: 0,
            checks_failed_open: 0,
        };
        CoreStatus {
            member: "rw.example.net".to_owned(),
            linked: true,
            ready: false,
            seq: None,
            final_frontier: None,
            uptime_secs: 90_061,
            modules: vec![
                module("debug", ModuleState::Running, 0, 0, 0),
                module("old", ModuleState::Failed, 3, 7, 2),
                module("gone", ModuleState::Unloaded, 0, 0, 0),
                module("bye", ModuleState::Stopping, 1, 0, 0),
            ],
        }
    }

    #[test]
    fn status_formats() {
        assert_eq!(
            status_lines(&core_status()),
            vec![
                "Member rw.example.net linked yes ready no uptime 1d1h1m1s",
                "State seq none final frontier none",
                "debug debug Running inbox 0/256 dropped 0 resyncs 0",
                "old debug Failed inbox 3/256 dropped 7 resyncs 2",
                "gone debug Unloaded inbox 0/256 dropped 0 resyncs 0",
                "bye debug Stopping inbox 1/256 dropped 0 resyncs 0",
            ]
        );
        // Zero units are omitted.
        let day = CoreStatus {
            uptime_secs: 86_400,
            ..core_status()
        };
        assert_eq!(
            status_lines(&day)[0],
            "Member rw.example.net linked yes ready no uptime 1d"
        );
        let mut s = core_status();
        s.modules.clear();
        s.seq = Some(StateSeq(42));
        s.final_frontier = Some(Stamp::ZERO);
        assert_eq!(
            status_lines(&s)[1],
            format!("State seq 42 final frontier {:?}", Stamp::ZERO)
        );
    }

    struct Run {
        ctx: Ctx,
        rx: mpsc::Receiver<HostRequest>,
    }

    /// A context as the host builds it: the read-only level view for every module, the full log handle only with
    /// the control grant.
    fn setup(control: bool, logging: Option<rustworld_log::LogHandle>) -> Run {
        let (mut parts, rx): (CtxParts, mpsc::Receiver<HostRequest>) = CtxParts::for_test("debug");
        parts.granted = BTreeSet::from([Scope::ServerNotice]);
        parts.control = control;
        parts.log_levels = logging.as_ref().map(rustworld_log::LogHandle::level_view);
        parts.logging = logging.filter(|_| control);
        Run {
            ctx: Ctx::new(parts),
            rx,
        }
    }

    fn message(text: &str) -> InboundMessage {
        InboundMessage {
            id: MessageId(1),
            from: SessionId(0x20),
            from_nick: "someone".to_owned(),
            from_account: Some("admin".to_owned()),
            secure: false,
            target: InboundTarget::Stealth("debug".to_owned()),
            kind: MsgKind::Privmsg,
            text: text.to_owned(),
            seen_by: Vec::new(),
        }
    }

    impl Run {
        fn send(&self, text: &str) {
            dispatch(
                &table(),
                &self.ctx,
                &message(text),
                "admin",
                &Arc::new(Shared::default()),
            );
        }

        fn replies(&mut self) -> Vec<String> {
            let mut lines = Vec::new();
            while let Ok(req) = self.rx.try_recv() {
                match req {
                    HostRequest::Submit {
                        action: Action::Message { text, .. },
                        ..
                    } => lines.push(text),
                    other => panic!("unexpected host request {:?}", other.origin()),
                }
            }
            lines
        }
    }

    #[test]
    fn loglevel_set_calls_through_to_the_log_handle() {
        let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
        let mut r = setup(true, Some(handle.clone()));
        r.send("LOGLEVEL");
        assert_eq!(r.replies(), vec!["(default) = info"]);

        r.send("LOGLEVEL module::debug DEBUG");
        assert_eq!(
            r.replies(),
            vec!["Log level module::debug = debug (not saved)"]
        );
        assert_eq!(
            handle.levels().get("module::debug").map(String::as_str),
            Some("debug")
        );

        r.send("loglevel (default) warn");
        assert_eq!(r.replies(), vec!["Log level (default) = warn (not saved)"]);
        assert_eq!(handle.levels().get("").map(String::as_str), Some("warn"));

        r.send("LOGLEVEL");
        assert_eq!(
            r.replies(),
            vec!["(default) = warn", "module::debug = debug"]
        );
    }

    #[test]
    fn loglevel_errors_and_usage() {
        let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
        let mut r = setup(true, Some(handle.clone()));
        r.send("LOGLEVEL a=b trace");
        assert_eq!(
            r.replies(),
            vec![r#"LOGLEVEL failed: invalid log target "a=b": character '=' not allowed"#]
        );
        r.send("LOGLEVEL module::debug loud");
        assert_eq!(
            r.replies(),
            vec![
                r#"LOGLEVEL failed: invalid log level "loud" (expected off, error, warn, info, debug or trace)"#
            ]
        );
        assert!(!handle.levels().contains_key("a=b"));
        r.send("LOGLEVEL module::debug");
        assert_eq!(r.replies(), vec!["Usage: LOGLEVEL [<target> <level>]"]);
    }

    #[test]
    fn loglevel_set_needs_the_control_grant() {
        let (_sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
        let mut r = setup(false, Some(handle.clone()));
        r.send("LOGLEVEL module::debug trace");
        assert_eq!(
            r.replies(),
            vec!["LOGLEVEL not permitted: module has no control grant"]
        );
        assert!(!handle.levels().contains_key("module::debug"));
        // Listing stays allowed, through the read-only view: the module has no log handle.
        assert!(r.ctx.logging().is_none());
        r.send("LOGLEVEL");
        assert_eq!(r.replies(), vec!["(default) = info"]);
    }

    #[test]
    fn loglevel_without_logger() {
        let mut r = setup(true, None);
        r.send("LOGLEVEL");
        assert_eq!(r.replies(), vec!["LOGLEVEL not available"]);
    }

    #[test]
    fn dbstatus_without_databases_or_control() {
        let mut r = setup(true, None);
        r.send("DBSTATUS");
        assert_eq!(r.replies(), vec!["No databases configured"]);
        let mut r = setup(false, None);
        r.send("DBSTATUS");
        assert_eq!(r.replies(), vec!["No databases configured"]);
    }

    #[test]
    fn status_without_control_is_refused() {
        let mut r = setup(false, None);
        r.send("STATUS");
        assert_eq!(
            r.replies(),
            vec!["STATUS not permitted: module has no control grant"]
        );
    }

    #[tokio::test]
    async fn status_with_control_replies_from_a_task() {
        let mut r = setup(true, None);
        r.send("status");
        let reply = match r.rx.recv().await.unwrap() {
            HostRequest::Control {
                request: ControlRequest::Status { reply },
                ..
            } => reply,
            other => panic!("expected status, got {:?}", other.origin()),
        };
        reply.send(core_status()).unwrap();
        let mut lines = Vec::new();
        while lines.len() < 6 {
            match r.rx.recv().await.unwrap() {
                HostRequest::Submit {
                    action: Action::Message { text, .. },
                    ..
                } => lines.push(text),
                other => panic!("unexpected host request {:?}", other.origin()),
            }
        }
        assert_eq!(lines, status_lines(&core_status()));
    }

    #[tokio::test]
    async fn status_reports_a_gone_host() {
        let mut r = setup(true, None);
        r.send("STATUS");
        // Drop the reply sender unanswered.
        drop(r.rx.recv().await.unwrap());
        let text = match r.rx.recv().await.unwrap() {
            HostRequest::Submit {
                action: Action::Message { text, .. },
                ..
            } => text,
            other => panic!("unexpected host request {:?}", other.origin()),
        };
        assert_eq!(text, "STATUS failed: control: host gone");
    }
}
