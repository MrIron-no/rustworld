//! Metrics through the module host: each load gets its own module families (replaced on reload, removed on unload),
//! and loads, reloads, failures and deliveries are counted.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rustworld_core::config::{ModuleEntry, ModuleSettings};
use rustworld_core::handover::SystemWallClock;
use rustworld_core::host::{HostDeps, ModuleHost};
use rustworld_core::metrics::{CounterVec, Metrics};
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, Presence, Registry, Scope,
    Subscription,
};
use rustworld_mesh::State;
use rustworld_metrics::ScrapeView;
use tokio::sync::mpsc;

/// Registers `seen{event}` in `init` (or fails `init` when the config says so) and counts every event.
struct Counting {
    fail_init: bool,
    seen: Option<CounterVec>,
    done: mpsc::UnboundedSender<()>,
}

static DONE: std::sync::Mutex<Option<mpsc::UnboundedSender<()>>> = std::sync::Mutex::new(None);

fn counting(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    let done = DONE.lock().unwrap().clone().unwrap();
    Ok(Box::new(Counting {
        fail_init: raw.get("fail_init").and_then(toml::Value::as_bool) == Some(true),
        seen: None,
        done,
    }))
}

impl Module for Counting {
    fn manifest(&self) -> Manifest {
        Manifest {
            presence: Presence::None,
            subscription: Subscription::all(),
            scopes: Scope::ALL.into_iter().collect(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if self.fail_init {
                return Err(ModuleError::Other("asked to fail".into()));
            }
            self.seen = Some(
                ctx.metrics()
                    .counter("seen", "Events seen", &["event"])
                    .map_err(|e| ModuleError::Other(e.to_string()))?,
            );
            let _ = self.done.send(());
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if let Some(seen) = &self.seen {
                seen.inc(&[d.event.kind().name()]);
            }
            let _ = self.done.send(());
            Ok(())
        })
    }
}

fn host(metrics: &Metrics) -> ModuleHost {
    let mut registry = Registry::new();
    registry.register("counting", counting);
    let mut h = ModuleHost::new(HostDeps {
        registry,
        member_name: "rw.test".into(),
        log: None,
        db: None,
        notify: None,
        audit: None,
        snapshot: Arc::new(RwLock::new(Arc::new(State::new()))),
        seq: Arc::new(RwLock::new(None)),
        action_seq: Arc::new(AtomicU64::new(1)),
        clock: Arc::new(SystemWallClock),
    });
    h.set_metrics(metrics.clone());
    h
}

fn entry(instance: &str) -> ModuleEntry {
    ModuleEntry {
        instance: instance.into(),
        kind: "counting".into(),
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
    }
}

async fn wait(rx: &mut mpsc::UnboundedReceiver<()>) {
    tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .unwrap()
        .unwrap();
}

fn ready() -> Delivery {
    Delivery {
        event: NetEvent::Ready,
        snapshot: Arc::new(State::new()),
        seq: None,
    }
}

fn render(m: &Metrics) -> String {
    m.render(ScrapeView::default())
}

/// The core tests share one probe channel: run them one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn module_families_follow_the_load_and_deliveries_are_counted() {
    let _serial = SERIAL.lock().await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    *DONE.lock().unwrap() = Some(tx);
    let metrics = Metrics::default();
    let mut h = host(&metrics);
    h.load(&entry("m1"), &toml::Table::new()).unwrap();
    wait(&mut rx).await;
    h.deliver(ready());
    wait(&mut rx).await;
    let text = render(&metrics);
    assert!(
        text.contains(r#"rustworld_module_counting_seen_total{instance="m1",event="ready"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_events_delivered_total{kind="ready"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_module_loads_total{instance="m1",kind="counting"} 1"#),
        "{text}"
    );

    // Reload: one family, started afresh.
    let (_effects, result) = h.reload("m1", &entry("m1"), &toml::Table::new());
    result.unwrap();
    wait(&mut rx).await;
    let text = render(&metrics);
    assert_eq!(
        text.matches("# TYPE rustworld_module_counting_seen counter")
            .count(),
        1,
        "{text}"
    );
    assert!(!text.contains(r#"event="ready"} 1"#), "{text}");
    assert!(
        text.contains(r#"rustworld_module_reloads_total{instance="m1",kind="counting"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_module_loads_total{instance="m1",kind="counting"} 2"#),
        "{text}"
    );

    // Unload: the module's families are gone.
    h.unload("m1", "test").unwrap();
    let text = render(&metrics);
    assert!(!text.contains("rustworld_module_counting_seen"), "{text}");
    assert!(metrics.modules().family_names().is_empty());
}

#[tokio::test]
async fn a_failed_init_is_counted() {
    let _serial = SERIAL.lock().await;
    let (tx, _rx) = mpsc::unbounded_channel();
    *DONE.lock().unwrap() = Some(tx);
    let metrics = Metrics::default();
    let mut h = host(&metrics);
    let mut table = toml::Table::new();
    table.insert("fail_init".into(), true.into());
    h.load(&entry("bad"), &table).unwrap();
    let want = r#"rustworld_module_failures_total{instance="bad",kind="counting",reason="init"} 1"#;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        h.reap();
        if render(&metrics).contains(want) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{}",
            render(&metrics)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
