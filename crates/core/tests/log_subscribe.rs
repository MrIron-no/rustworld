//! Log subscriptions through the module host: `Ctx::subscribe_log` and `NetEvent::LogRecord`.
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
use rustworld_log::LogHandle;
use rustworld_log::config::LogConfig;
use rustworld_mesh::State;
use tokio::sync::mpsc;
use tracing::{Dispatch, Level};

/// What the test module tells the test.
#[derive(Debug)]
enum Seen {
    Subscribed(bool),
    Record {
        target: String,
        level: Level,
        text: String,
    },
    /// Any other event.
    Other(NetEvent),
}

/// Holds a `gate = true` listener before each delivery until the test adds permits.
static GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(0);

/// Subscribes at `level` in `init`; reports each `LogRecord` and, with `echo`, logs again under its own target while
/// handling it.
struct Listener {
    tx: mpsc::UnboundedSender<Seen>,
    level: Level,
    /// Subscribes a second time, at this level, right after the first.
    again: Option<Level>,
    echo: bool,
    /// Waits for a [`GATE`] permit before handling each delivery: a slow module.
    gate: bool,
}

impl Module for Listener {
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
            HAS_LOGGING.lock().unwrap().insert(
                ctx.instance().to_owned(),
                (ctx.logging().is_some(), ctx.log_levels().is_some()),
            );
            let mut ok = ctx.subscribe_log(self.level);
            if let Some(level) = self.again {
                ok &= ctx.subscribe_log(level);
            }
            let _ = self.tx.send(Seen::Subscribed(ok));
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if self.gate {
                GATE.acquire().await.unwrap().forget();
            }
            if let NetEvent::LogRecord {
                target,
                level,
                text,
            } = d.event
            {
                if self.echo {
                    ctx.log_event(Level::WARN, None, &format!("echo of {text}"));
                    tokio::task::yield_now().await;
                    ctx.log_event(Level::ERROR, Some("deep"), "after await");
                }
                let _ = self.tx.send(Seen::Record {
                    target,
                    level,
                    text,
                });
            } else {
                let _ = self.tx.send(Seen::Other(d.event));
            }
            Ok(())
        })
    }
}

/// Instance → whether its `Ctx` got the full log handle (`Ctx::logging`) and the read-only level view
/// (`Ctx::log_levels`).
static HAS_LOGGING: std::sync::Mutex<std::collections::BTreeMap<String, (bool, bool)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

type Senders = std::sync::Mutex<std::collections::BTreeMap<String, mpsc::UnboundedSender<Seen>>>;
static SENDERS: std::sync::LazyLock<Senders> = std::sync::LazyLock::new(Senders::default);

fn listener(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let tag = raw.get("tag").and_then(|v| v.as_str()).unwrap_or_default();
    let tx = SENDERS.lock().unwrap().get(tag).cloned().unwrap();
    let level_of = |key: &str| match raw.get(key).and_then(|v| v.as_str()) {
        Some("debug") => Some(Level::DEBUG),
        Some("warn") => Some(Level::WARN),
        Some(_) => Some(Level::INFO),
        None => None,
    };
    let level = level_of("level").unwrap_or(Level::INFO);
    let again = level_of("again");
    let echo = raw.get("echo").and_then(|v| v.as_bool()).unwrap_or(false);
    let gate = raw.get("gate").and_then(|v| v.as_bool()).unwrap_or(false);
    Ok(Box::new(Listener {
        tx,
        level,
        again,
        echo,
        gate,
    }))
}

fn host(log: Option<LogHandle>) -> ModuleHost {
    let mut registry = Registry::new();
    registry.register("listener", listener);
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

fn entry(instance: &str, inbox: usize) -> ModuleEntry {
    entry_with(instance, inbox, false)
}

fn entry_with(instance: &str, inbox: usize, control: bool) -> ModuleEntry {
    ModuleEntry {
        instance: instance.into(),
        kind: "listener".into(),
        config: PathBuf::from(format!("{instance}.toml")),
        enabled: true,
        scopes: None,
        inbox: None,
        settings: ModuleSettings {
            inbox: Some(inbox),
            ..ModuleSettings::default()
        },
        databases: None,
        control: control.then_some(true),
        temp_nicks: None,
    }
}

fn logger() -> (Dispatch, LogHandle) {
    let (sub, handle) = rustworld_log::build(&LogConfig::default()).unwrap();
    (Dispatch::new(sub), handle)
}

/// Loads `instance` (tag `tag`, extra config `extra`), waits for its `init` and applies its requests.
async fn load(
    h: &mut ModuleHost,
    instance: &str,
    tag: &str,
    extra: &str,
) -> (mpsc::UnboundedReceiver<Seen>, bool) {
    load_with_inbox(h, instance, tag, extra, 64).await
}

/// [`load`] with an inbox of `inbox` deliveries.
async fn load_with_inbox(
    h: &mut ModuleHost,
    instance: &str,
    tag: &str,
    extra: &str,
    inbox: usize,
) -> (mpsc::UnboundedReceiver<Seen>, bool) {
    load_entry(h, &entry(instance, inbox), tag, extra).await
}

/// [`load`] of `entry`.
async fn load_entry(
    h: &mut ModuleHost,
    entry: &ModuleEntry,
    tag: &str,
    extra: &str,
) -> (mpsc::UnboundedReceiver<Seen>, bool) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    SENDERS.lock().unwrap().insert(tag.to_owned(), tx);
    let table: toml::Table = toml::from_str(&format!("tag = \"{tag}\"\n{extra}")).unwrap();
    h.load(entry, &table).unwrap();
    let Some(Seen::Subscribed(ok)) = rx.recv().await else {
        panic!("no init")
    };
    pump(h).await;
    (rx, ok)
}

/// Applies every pending host request.
async fn pump(h: &mut ModuleHost) {
    tokio::task::yield_now().await;
    while let Ok(req) = h.requests().try_recv() {
        h.handle_request(req);
    }
}

async fn next_record(rx: &mut mpsc::UnboundedReceiver<Seen>) -> (String, Level, String) {
    match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
        Ok(Some(Seen::Record {
            target,
            level,
            text,
        })) => (target, level, text),
        other => panic!("expected a record, got {other:?}"),
    }
}

async fn nothing_more(rx: &mut mpsc::UnboundedReceiver<Seen>) {
    let next = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await;
    assert!(next.is_err(), "unexpected {next:?}");
}

#[tokio::test]
async fn subscribe_log_without_logging_is_false() {
    let mut h = host(None);
    let (_rx, ok) = load(&mut h, "solo", "nolog", "").await;
    assert!(!ok);
}

#[tokio::test]
async fn delivers_own_instance_records_at_or_above_the_level() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log.clone()));
    let (mut rx, ok) = load(&mut h, "own", "own", "level = \"info\"").await;
    assert!(ok);
    assert_eq!(log.subscriptions(), 1);

    rustworld_log::runtime::emit_message("module::own", tracing::Level::DEBUG, "too verbose");
    rustworld_log::runtime::emit_message("module::other", tracing::Level::ERROR, "another module");
    tracing::error!(target: "rustworld::core", "the core");
    rustworld_log::runtime::emit_message(
        "module::ownx",
        tracing::Level::ERROR,
        "a different instance",
    );
    rustworld_log::runtime::emit(
        "module::own",
        Level::WARN,
        &["message", "user"],
        [Some(&"kept"), Some(&"nick")],
    );
    rustworld_log::runtime::emit_message("module::own::limits", tracing::Level::INFO, "child");

    assert_eq!(
        next_record(&mut rx).await,
        ("module::own".into(), Level::WARN, "kept user=nick".into())
    );
    assert_eq!(
        next_record(&mut rx).await,
        ("module::own::limits".into(), Level::INFO, "child".into())
    );
    nothing_more(&mut rx).await;
}

#[tokio::test]
async fn records_logged_while_handling_a_record_are_not_delivered_back() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log));
    let (mut rx, _) = load(&mut h, "echo", "echo", "echo = true").await;

    rustworld_log::runtime::emit_message("module::echo", tracing::Level::WARN, "first");
    assert_eq!(next_record(&mut rx).await.2, "first");
    // The echo and the record after the await were logged while handling: neither comes back.
    nothing_more(&mut rx).await;

    // Outside a handler, records still come through.
    rustworld_log::runtime::emit_message("module::echo", tracing::Level::WARN, "second");
    assert_eq!(next_record(&mut rx).await.2, "second");
    nothing_more(&mut rx).await;
}

#[tokio::test]
async fn a_full_queue_drops_and_counts() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log));
    let (_rx, _) = load(&mut h, "busy", "busy", "").await;
    assert_eq!(h.status()[0].log_dropped, 0);

    // A current-thread runtime: nothing drains the queue while this loop runs.
    for i in 0..rustworld_log::subscribe::QUEUE_CAPACITY + 7 {
        rustworld_log::runtime::emit_message(
            "module::busy",
            tracing::Level::INFO,
            &format!("line {i}"),
        );
    }
    assert_eq!(h.status()[0].log_dropped, 7);
}

#[tokio::test]
async fn unload_unsubscribes() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log.clone()));
    let (_rx, _) = load(&mut h, "gone", "gone", "").await;
    assert_eq!(log.subscriptions(), 1);
    h.unload("gone", "bye").unwrap();
    assert_eq!(log.subscriptions(), 0);
}

#[tokio::test]
async fn reload_replaces_the_subscription() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log.clone()));
    let (_old, _) = load(&mut h, "re", "re-old", "").await;
    assert_eq!(log.subscriptions(), 1);

    let (tx, mut rx) = mpsc::unbounded_channel();
    SENDERS.lock().unwrap().insert("re-new".to_owned(), tx);
    let table: toml::Table = toml::from_str("tag = \"re-new\"").unwrap();
    let (_effects, result) = h.reload("re", &entry("re", 64), &table);
    result.unwrap();
    // The old load's subscription went with its unload.
    assert_eq!(log.subscriptions(), 0);
    assert!(matches!(rx.recv().await, Some(Seen::Subscribed(true))));
    pump(&mut h).await;
    assert_eq!(log.subscriptions(), 1);

    rustworld_log::runtime::emit_message("module::re", tracing::Level::WARN, "to the new load");
    assert_eq!(next_record(&mut rx).await.2, "to the new load");
}

#[tokio::test]
async fn subscribing_again_replaces_the_level() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log.clone()));
    let (mut rx, ok) = load(
        &mut h,
        "twice",
        "twice",
        "level = \"warn\"\nagain = \"debug\"",
    )
    .await;
    assert!(ok);
    assert_eq!(log.subscriptions(), 1);
    rustworld_log::runtime::emit_message("module::twice", tracing::Level::DEBUG, "debug");
    rustworld_log::runtime::emit_message("module::twice", tracing::Level::WARN, "warn");
    // Once each, at the second subscription's level.
    assert_eq!(next_record(&mut rx).await.2, "debug");
    assert_eq!(next_record(&mut rx).await.2, "warn");
    nothing_more(&mut rx).await;
}

/// Log records leave a reserve in the inbox for network events: a noisy subscription on a slow module drops records
/// (counted in `log_dropped`) instead of filling the inbox, so deltas still fit and the module neither goes stale
/// nor overflows.
#[tokio::test]
async fn log_records_leave_room_in_the_inbox_for_network_events() {
    const INBOX: usize = 16;
    const RESERVE: usize = 8; // max(8, INBOX / 4)
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log));
    let (mut rx, ok) = load_with_inbox(&mut h, "slow", "slow", "gate = true", INBOX).await;
    assert!(ok);

    // The module is held at its first delivery; the forwarder gets to run on every yield.
    for i in 0..200 {
        rustworld_log::runtime::emit_message(
            "module::slow",
            tracing::Level::INFO,
            &format!("noise {i}"),
        );
        if i % 10 == 0 {
            tokio::task::yield_now().await;
        }
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let s = &h.status()[0];
    // One record is being handled; the others leave the reserve free.
    assert_eq!(s.inbox_len, INBOX - RESERVE, "{s:?}");
    assert!(s.log_dropped >= 150, "{s:?}");

    // The reserve takes every delta.
    for n in 0..RESERVE as u128 {
        h.deliver(Delivery {
            event: NetEvent::UserConnected {
                session: rustworld_mesh::SessionId(n),
                nick: format!("u{n}"),
                kind: rustworld_core::ConnectKind::Live,
            },
            snapshot: Arc::new(State::new()),
            seq: None,
        });
    }
    let s = &h.status()[0];
    assert_eq!((s.dropped, s.resyncs, s.skipped), (0, 0, 0), "{s:?}");
    assert_eq!(s.inbox_len, INBOX);
    assert!(h.take_effects().is_empty());

    // Released, the module gets the queued records, then every delta.
    GATE.add_permits(1000);
    let mut deltas = 0;
    while deltas < RESERVE {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Some(Seen::Other(NetEvent::UserConnected { .. }))) => deltas += 1,
            Ok(Some(Seen::Record { .. })) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(h.status()[0].state, rustworld_core::ModuleState::Running);
}

/// Only a module granted `control` gets the full log handle; every module can still subscribe to its own records, and
/// the host holds the one subscriber, so no other code can subscribe to a module's records.
#[tokio::test]
async fn only_control_modules_get_the_log_handle_and_all_subscribe_to_their_own() {
    let (dispatch, log) = logger();
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let mut h = host(Some(log.clone()));
    let (mut plain_rx, ok) = load(&mut h, "plain", "plain", "").await;
    assert!(ok);
    let (_ctl_rx, ok) = load_entry(&mut h, &entry_with("ctl", 64, true), "ctl", "").await;
    assert!(ok);
    // Every module may read the levels; only the control module may change them.
    assert_eq!(
        HAS_LOGGING.lock().unwrap().get("plain"),
        Some(&(false, true))
    );
    assert_eq!(HAS_LOGGING.lock().unwrap().get("ctl"), Some(&(true, true)));
    assert_eq!(log.subscriptions(), 2);
    // The host took the subscriber: nobody else can have it.
    assert!(log.take_subscriber().is_none());

    rustworld_log::runtime::emit_message("module::plain", Level::INFO, "own record");
    assert_eq!(next_record(&mut plain_rx).await.2, "own record");
}
