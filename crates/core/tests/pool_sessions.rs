//! Pool sessions arrive asynchronously: a large batch whose `NewSession` replies are slow does not hold the core
//! actor up. Mesh updates and other modules' requests are served while the batch waits for its sessions, the session
//! requests in flight stay bounded, and the users are introduced once the replies come.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use ircu3_core::netconfig::NetConfig;
use rustworld_core::actor::{Core, POOL_SESSIONS_IN_FLIGHT, Services};
use rustworld_core::config;
use rustworld_core::pool::UserSpec;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, PoolEvent, Presence,
    Registry, Scope, Subscription,
};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{
    Action, MeshCommand, MeshHandle, MeshUpdate, MsgKind, MsgTarget, Outcome, ServerId, SessionId,
    Source, State,
};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

#[derive(Default)]
struct Sink {
    ctx: Option<Ctx>,
    events: Vec<NetEvent>,
}

static SINKS: LazyLock<Mutex<BTreeMap<String, Sink>>> = LazyLock::new(Default::default);

fn ctx_of(tag: &str) -> Option<Ctx> {
    SINKS.lock().unwrap().get(tag).and_then(|s| s.ctx.clone())
}

fn events(tag: &str) -> Vec<NetEvent> {
    SINKS
        .lock()
        .unwrap()
        .get(tag)
        .map(|s| s.events.clone())
        .unwrap_or_default()
}

struct Probe {
    tag: String,
}

fn probe(raw: &toml::Table) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(Probe {
        tag: raw["tag"].as_str().unwrap_or_default().to_owned(),
    }))
}

impl Module for Probe {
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
            SINKS
                .lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .ctx = Some(ctx.clone());
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            SINKS
                .lock()
                .unwrap()
                .entry(self.tag.clone())
                .or_default()
                .events
                .push(d.event);
            Ok(())
        })
    }
}

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique(name: &str) -> String {
    format!(
        "{name}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

const MEMBER: &str = "rw.test";
const MEMBER_ID: u32 = 7;

/// What the held backend received and holds.
#[derive(Default)]
struct Backend {
    /// `NewSession` replies not answered yet.
    held: Vec<oneshot::Sender<SessionId>>,
    /// The most replies held at once.
    most_held: usize,
    /// Answer every `NewSession` at once from now on.
    answer: bool,
    next: u128,
    submitted: Vec<Action>,
}

impl Backend {
    fn release(&mut self) {
        self.answer = true;
        for reply in std::mem::take(&mut self.held) {
            let _ = reply.send(SessionId(self.next));
            self.next += 1;
        }
    }
}

/// A backend that holds every `NewSession` reply until released, and confirms every submit.
fn held_backend() -> (MeshHandle, mpsc::Sender<MeshUpdate>, Arc<Mutex<Backend>>) {
    let (up_tx, up_rx) = mpsc::channel(64);
    let (cmd_tx, mut cmd_rx) = mpsc::channel(4096);
    let backend = Arc::new(Mutex::new(Backend {
        next: 1000,
        ..Backend::default()
    }));
    let shared = Arc::clone(&backend);
    let up = up_tx.clone();
    tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                MeshCommand::NewSession { reply } => {
                    let mut b = shared.lock().unwrap();
                    if b.answer {
                        let _ = reply.send(SessionId(b.next));
                        b.next += 1;
                    } else {
                        b.held.push(reply);
                        b.most_held = b.most_held.max(b.held.len());
                    }
                }
                MeshCommand::Submit { id, action } => {
                    shared.lock().unwrap().submitted.push(action);
                    let _ = up.try_send(MeshUpdate::Outcome {
                        id,
                        outcome: Outcome::Confirmed,
                    });
                }
                MeshCommand::Shutdown { .. } => break,
                MeshCommand::XQueryDone { .. } => {}
            }
        }
    });
    let mesh = MeshHandle {
        updates: up_rx,
        commands: cmd_tx,
        member_name: MEMBER.into(),
        member_id: ServerId(MEMBER_ID),
    };
    (mesh, up_tx, backend)
}

fn netconfig(max: u16) -> NetConfig {
    let member = |id: u32, name: &str, role: &str| {
        serde_json::json!({
            "id": id, "name": name, "role": role, "votes": 1, "cert_sha256": "ab".repeat(32),
        })
    };
    let mut config: NetConfig = serde_json::from_value(serde_json::json!({
        "version": 1,
        "name": "testnet",
        "admin_key": "0123456789abcdef".repeat(4),
        "members": [member(1, "hub.test", "hub"), member(MEMBER_ID, MEMBER, "service")],
        "links": [],
        "services": [{"member": MEMBER, "scopes": ["pseudo"], "nicks": ["*"], "max_pseudo_users": max}],
    }))
    .unwrap();
    config.oper_classes = ircu3_core::oper::default_oper_classes();
    config
}

fn network(extra: bool) -> Arc<State> {
    let mut b = StateBuilder::new().netconfig(netconfig(1000)).user(
        1,
        "Oper",
        "o",
        "oper.test",
        "10.0.0.1",
    );
    if extra {
        b = b.user(2, "Fresh", "f", "user.test", "10.0.0.2");
    }
    Arc::new(b.build())
}

/// Polls `f` every 5 ms until it holds; panics after `within`.
async fn until(what: &str, within: Duration, f: impl Fn() -> bool) {
    let deadline = Instant::now() + within;
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn user(tag: u64) -> UserSpec {
    UserSpec {
        tls: true,
        tag,
        nick: format!("c{tag}"),
        ident: "clone".into(),
        host: "clone.test".into(),
        ip: None,
        realname: "Clone".into(),
        umodes: "+i".into(),
        account: None,
    }
}

/// 500 users waiting for their sessions: a live update and another module's submit are served meanwhile, at most
/// [`POOL_SESSIONS_IN_FLIGHT`] session requests are out at once, and every user is introduced once the replies come.
#[tokio::test]
async fn a_large_batch_waiting_for_sessions_does_not_hold_the_actor() {
    let (svc, other) = (unique("svc"), unique("other"));
    let dir = std::env::temp_dir().join(unique("rw-pool-sessions"));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, tag) in [("svc.toml", &svc), ("other.toml", &other)] {
        std::fs::write(dir.join(file), format!("tag = \"{tag}\"\n")).unwrap();
    }
    let core_toml = format!(
        "[member]\nname = \"{MEMBER}\"\nid = {MEMBER_ID}\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [[module]]\ninstance = \"svc\"\nkind = \"probe\"\nconfig = \"svc.toml\"\nscopes = [\"pseudo\"]\ninbox = 2048\n\
         [[module]]\ninstance = \"other\"\nkind = \"probe\"\nconfig = \"other.toml\"\nscopes = [\"pseudo\", \"server.notice\"]\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core_toml).unwrap();
    let cfg = config::load(&path).unwrap();
    let (mesh, up, backend) = held_backend();
    let mut registry = Registry::new();
    registry.register("probe", probe);
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    let _core = Core::start(cfg, mesh, registry, services);
    let long = Duration::from_secs(30);
    until("loaded", long, || {
        ctx_of(&svc).is_some() && ctx_of(&other).is_some()
    })
    .await;
    up.send(MeshUpdate::Linked).await.unwrap();
    up.send(MeshUpdate::Snapshot {
        state: network(false),
    })
    .await
    .unwrap();
    until("ready", long, || {
        [&svc, &other]
            .iter()
            .all(|t| events(t).iter().any(|e| matches!(e, NetEvent::Ready)))
    })
    .await;
    let (ctx, other_ctx) = (ctx_of(&svc).unwrap(), ctx_of(&other).unwrap());

    ctx.spawn_users((0..500).map(user).collect()).unwrap();
    until("session requests", long, || {
        !backend.lock().unwrap().held.is_empty()
    })
    .await;

    // Not one session has come; the actor serves the mesh and the other module all the same, well within the
    // backend's reply time-out.
    let quick = Duration::from_secs(2);
    up.send(MeshUpdate::Live {
        state: network(true),
        hints: vec![],
        full: false,
        frontier: None,
    })
    .await
    .unwrap();
    until("live state published", quick, || {
        other_ctx.snapshot().users.contains_key(&SessionId(2))
    })
    .await;
    let notice = Action::Message {
        source: Source::Server,
        target: MsgTarget::User(SessionId(1)),
        kind: MsgKind::Notice,
        text: "still here".into(),
    };
    other_ctx.submit(notice.clone()).unwrap();
    until("other module's submit", quick, || {
        backend.lock().unwrap().submitted.contains(&notice)
    })
    .await;
    {
        let b = backend.lock().unwrap();
        assert!(
            b.submitted
                .iter()
                .all(|a| !matches!(a, Action::Introduce(_)))
        );
        assert!(b.held.len() <= POOL_SESSIONS_IN_FLIGHT, "{}", b.held.len());
    }

    backend.lock().unwrap().release();
    until("every user introduced", long, || {
        let b = backend.lock().unwrap();
        b.submitted
            .iter()
            .filter(|a| matches!(a, Action::Introduce(_)))
            .count()
            == 500
    })
    .await;
    let b = backend.lock().unwrap();
    assert!(b.most_held <= POOL_SESSIONS_IN_FLIGHT, "{}", b.most_held);
    let refused = events(&svc)
        .iter()
        .filter(|e| matches!(e, NetEvent::PoolUser(PoolEvent::Refused { .. })))
        .count();
    assert_eq!(refused, 0);
}
