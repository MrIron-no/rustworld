//! `Ctx::log_event`: records under the module's own `module::<instance>` target, reaching irc sinks and log
//! subscriptions like any other record of that target.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rustworld_core::config::{ModuleEntry, ModuleSettings};
use rustworld_core::handover::SystemWallClock;
use rustworld_core::host::{HostDeps, ModuleHost};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, Registry,
    Subscription,
};
use rustworld_log::config::LogConfig;
use rustworld_log::{IrcLogLine, LogHandle};
use rustworld_mesh::State;
use tokio::sync::mpsc;
use tracing::{Dispatch, Level};

/// What the test module tells the test.
#[derive(Debug)]
enum Seen {
    /// Its context, from `init`.
    Ctx(Ctx),
    /// A `LogRecord` it received.
    Record {
        target: String,
        level: Level,
        text: String,
    },
}

/// Hands its context to the test; with `subscribe = true` also subscribes to its records at TRACE and reports them.
struct Probe {
    tx: mpsc::UnboundedSender<Seen>,
    subscribe: bool,
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::None,
            subscription: Subscription::all(),
            scopes: Default::default(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if self.subscribe {
                assert!(ctx.subscribe_log(Level::TRACE));
            }
            let _ = self.tx.send(Seen::Ctx(ctx.clone()));
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if let NetEvent::LogRecord {
                target,
                level,
                text,
            } = d.event
            {
                let _ = self.tx.send(Seen::Record {
                    target,
                    level,
                    text,
                });
            }
            Ok(())
        })
    }
}

type Senders = std::sync::Mutex<std::collections::BTreeMap<String, mpsc::UnboundedSender<Seen>>>;
static SENDERS: std::sync::LazyLock<Senders> = std::sync::LazyLock::new(Senders::default);

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let tag = raw.get("tag").and_then(|v| v.as_str()).unwrap_or_default();
    let tx = SENDERS.lock().unwrap().get(tag).cloned().unwrap();
    let subscribe = raw
        .get("subscribe")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok(Box::new(Probe { tx, subscribe }))
}

fn host(log: Option<LogHandle>) -> ModuleHost {
    let mut registry = Registry::new();
    registry.register("probe", probe);
    ModuleHost::new(HostDeps {
        registry,
        member_name: "rw.test".into(),
        log,
        db: None,
        notify: None,
        audit: None,
        snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
        seq: Arc::new(RwLock::new(None)),
        action_seq: Arc::new(AtomicU64::new(1)),
        clock: Arc::new(SystemWallClock),
    })
}

/// Loads a probe as `instance` (tag `tag`, extra config `extra`); returns its context and its report stream.
async fn load(
    h: &mut ModuleHost,
    instance: &str,
    tag: &str,
    extra: &str,
) -> (Ctx, mpsc::UnboundedReceiver<Seen>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    SENDERS.lock().unwrap().insert(tag.to_owned(), tx);
    let table: toml::Table = toml::from_str(&format!("tag = \"{tag}\"\n{extra}")).unwrap();
    let entry = ModuleEntry {
        instance: instance.into(),
        kind: "probe".into(),
        config: PathBuf::from(format!("{instance}.toml")),
        enabled: true,
        scopes: None,
        inbox: None,
        settings: ModuleSettings {
            inbox: Some(64),
            ..ModuleSettings::default()
        },
        databases: None,
        control: None,
        temp_nicks: None,
    };
    h.load(&entry, &table).unwrap();
    let Some(Seen::Ctx(ctx)) = rx.recv().await else {
        panic!("no init")
    };
    tokio::task::yield_now().await;
    while let Ok(req) = h.requests().try_recv() {
        h.handle_request(req);
    }
    (ctx, rx)
}

#[derive(serde::Deserialize)]
struct Root {
    logging: LogConfig,
}

/// A logger at level `trace` with one irc sink (`#ops` via `x`, level `trace`) whose table also holds `sink_extra`.
fn logger(sink_extra: &str) -> (Dispatch, LogHandle) {
    let src = format!(
        "[logging]\ndefault = \"trace\"\n\
         [[logging.sink]]\nkind = \"irc\"\nchannel = \"#ops\"\nvia = \"x\"\nlevel = \"trace\"\n\
         {sink_extra}\n"
    );
    let cfg = toml::from_str::<Root>(&src).unwrap().logging;
    let (sub, handle) = rustworld_log::build(&cfg).unwrap();
    (Dispatch::new(sub), handle)
}

fn texts(rx: &mut mpsc::Receiver<IrcLogLine>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(line) = rx.try_recv() {
        out.push(line.text);
    }
    out
}

#[tokio::test]
async fn a_sink_on_the_module_target_gets_every_level() {
    let (dispatch, log) = logger("targets = [\"module::x\"]");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut rx = log.irc_lines().remove(0);
    let mut h = host(None);
    let (ctx, _seen) = load(&mut h, "x", "levels", "").await;
    for level in [
        Level::TRACE,
        Level::DEBUG,
        Level::INFO,
        Level::WARN,
        Level::ERROR,
    ] {
        ctx.log_event(level, None, &format!("at {level}"));
    }
    rustworld_log::runtime::emit_message("module::y", tracing::Level::WARN, "another module");
    // Only the core's events may use a module target: a `tracing` macro posing as module x is dropped.
    tracing::error!(target: "module::x", "forged");
    assert_eq!(
        texts(&mut rx),
        [
            "[TRACE] module::x: at TRACE",
            "[DEBUG] module::x: at DEBUG",
            "[INFO] module::x: at INFO",
            "[WARN] module::x: at WARN",
            "[ERROR] module::x: at ERROR",
        ]
    );
}

#[tokio::test]
async fn a_sub_target_is_below_the_module_target_and_can_be_excluded() {
    let (dispatch, log) = logger("targets = [\"module::x\"]\nexclude = [\"module::x::limits\"]");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut rx = log.irc_lines().remove(0);
    let mut h = host(None);
    let (ctx, _seen) = load(&mut h, "x", "sub", "").await;
    ctx.log_event(Level::WARN, Some("limits"), "limit line");
    ctx.log_event(Level::WARN, Some("other_2"), "other line");
    ctx.log_event(Level::WARN, None, "plain line");
    assert_eq!(
        texts(&mut rx),
        [
            "[WARN] module::x::other_2: other line",
            "[WARN] module::x: plain line",
        ]
    );

    // Without the exclusion the sub-target line arrives under `module::x::limits`.
    let (dispatch, log) = logger("targets = [\"module::x::limits\"]");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut rx = log.irc_lines().remove(0);
    ctx.log_event(Level::WARN, Some("limits"), "limit line");
    ctx.log_event(Level::WARN, None, "plain line");
    assert_eq!(texts(&mut rx), ["[WARN] module::x::limits: limit line"]);
}

#[tokio::test]
async fn an_invalid_sub_target_is_not_used() {
    let (dispatch, log) = logger("targets = [\"module::x\"]");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut rx = log.irc_lines().remove(0);
    let mut h = host(None);
    let (ctx, _seen) = load(&mut h, "x", "invalid", "").await;
    // Not one of `[a-z0-9_]+`: each would name a target outside `module::x::…` or an odd one inside it.
    for bad in ["", "Limits", "a::b", "::y", "a b", "é", "-"] {
        ctx.log_event(Level::INFO, Some(bad), "line");
    }
    let lines = texts(&mut rx);
    // One warning (the first time only), then every line under the module's own target.
    assert_eq!(lines.len(), 8, "{lines:?}");
    assert!(
        lines[0].starts_with("[WARN] module::x: invalid log sub-target"),
        "{lines:?}"
    );
    assert!(
        lines[1..].iter().all(|l| l == "[INFO] module::x: line"),
        "{lines:?}"
    );
}

#[tokio::test]
async fn subscribe_log_receives_log_event_records() {
    let (dispatch, log) = logger("");
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log));
    let (ctx, mut seen) = load(&mut h, "sub", "subscribe", "subscribe = true").await;
    ctx.log_event(Level::DEBUG, None, "plain");
    ctx.log_event(Level::ERROR, Some("limits"), "child");
    for (target, level, text) in [
        ("module::sub", Level::DEBUG, "plain"),
        ("module::sub::limits", Level::ERROR, "child"),
    ] {
        match tokio::time::timeout(Duration::from_secs(5), seen.recv()).await {
            Ok(Some(Seen::Record {
                target: t,
                level: l,
                text: x,
            })) => assert_eq!((t.as_str(), l, x.as_str()), (target, level, text)),
            other => panic!("expected a record, got {other:?}"),
        }
    }
}
