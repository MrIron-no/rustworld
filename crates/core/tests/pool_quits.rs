//! Pool users quit in bulk survive a congested mesh command queue: the core queues the quits and submits each one
//! as room frees up, so none is lost, and the actor serves other inputs meanwhile.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use ircu3_core::netconfig::NetConfig;
use rustworld_core::actor::{Core, Services};
use rustworld_core::config;
use rustworld_core::pool::UserSpec;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, Manifest, Module, ModuleError, NetEvent, PoolEvent, Presence,
    Registry, Scope, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Action, MeshCommand, MeshHandle, ServerId, SessionId, State};
use tokio::sync::{mpsc, watch};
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

fn landed(tag: &str) -> BTreeSet<SessionId> {
    events(tag)
        .into_iter()
        .filter_map(|e| match e {
            NetEvent::PoolUser(PoolEvent::Landed { session, .. }) => Some(session),
            _ => None,
        })
        .collect()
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
/// The command queue's capacity: the real ircu3 driver's.
const CAPACITY: usize = 16;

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

fn network() -> State {
    StateBuilder::new()
        .netconfig(netconfig(1000))
        .user(1, "Oper", "o", "oper.test", "10.0.0.1")
        .build()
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

/// Puts a relay between the core and `mesh`'s command queue: the core's queue holds [`CAPACITY`] commands, and the
/// relay passes them on only while the gate is open (`true`).
fn gated(mesh: MeshHandle) -> (MeshHandle, watch::Sender<bool>) {
    let (tx, mut rx) = mpsc::channel::<MeshCommand>(CAPACITY);
    let (gate_tx, mut gate) = watch::channel(true);
    let fake = mesh.commands.clone();
    tokio::spawn(async move {
        loop {
            if gate.wait_for(|open| *open).await.is_err() {
                return;
            }
            let Some(cmd) = rx.recv().await else { return };
            if fake.send(cmd).await.is_err() {
                return;
            }
        }
    });
    (
        MeshHandle {
            commands: tx,
            ..mesh
        },
        gate_tx,
    )
}

/// The quit reasons the fake received, by session.
fn quits(fake: &FakeControl) -> BTreeMap<SessionId, String> {
    fake.submitted()
        .into_iter()
        .filter_map(|(_, a)| match a {
            Action::Quit { session, reason } => Some((session, reason)),
            _ => None,
        })
        .collect()
}

/// 200 landed pool users of a module unloaded while the mesh takes no command: every one of their quits is submitted
/// once the mesh takes commands again, and the actor answers meanwhile.
#[tokio::test]
async fn unloading_two_hundred_pool_users_quits_every_one_under_backpressure() {
    let svc = unique("svc");
    let dir = std::env::temp_dir().join(unique("rw-pool-quits"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("svc.toml"), format!("tag = \"{svc}\"\n")).unwrap();
    let core_toml = format!(
        "[member]\nname = \"{MEMBER}\"\nid = {MEMBER_ID}\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [[module]]\ninstance = \"svc\"\nkind = \"probe\"\nconfig = \"svc.toml\"\nscopes = [\"pseudo\"]\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core_toml).unwrap();
    let cfg = config::load(&path).unwrap();
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(MEMBER_ID));
    let (mesh, gate) = gated(mesh);
    let mut registry = Registry::new();
    registry.register("probe", probe);
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    let core = Core::start(cfg, mesh, registry, services);
    let long = Duration::from_secs(30);
    until("loaded", long, || ctx_of(&svc).is_some()).await;
    fake.link();
    until("ready", long, || {
        events(&svc).iter().any(|e| matches!(e, NetEvent::Ready))
    })
    .await;
    fake.push_live(network(), vec![]);
    let ctx = ctx_of(&svc).unwrap();
    until("network config", long, || ctx.snapshot().network.is_some()).await;

    ctx.spawn_users((0..200).map(user).collect()).unwrap();
    until("landed", long, || landed(&svc).len() == 200).await;
    let sessions = landed(&svc);

    // The mesh takes no command any more: the core's queue fills up with the first quits.
    gate.send_replace(false);
    core.unload("svc").await.unwrap();
    // Well past the core's bounded waits for room: the rest are not given up.
    let quick = Duration::from_millis(500);
    for _ in 0..4 {
        let status = tokio::time::timeout(quick, core.status()).await;
        assert!(status.is_ok(), "the actor does not answer");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    gate.send_replace(true);
    until("every quit submitted", long, || {
        let q = quits(&fake);
        sessions.iter().all(|s| q.contains_key(s))
    })
    .await;
    let q = quits(&fake);
    assert!(sessions.iter().all(|s| q[s] == "module unloaded"), "{q:?}");
}

/// A module asking again and again to quit a pool user whose quit is still queued does not grow the core's queue:
/// with the mesh taking no command, 100 more asks for the last of 40 users are one quit once the mesh takes commands
/// again, and a batch from `quit_users` quits each of its users once.
#[tokio::test]
async fn repeated_quits_of_a_queued_user_are_submitted_once() {
    let svc = unique("svc");
    let dir = std::env::temp_dir().join(unique("rw-pool-quits"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("svc.toml"), format!("tag = \"{svc}\"\n")).unwrap();
    let core_toml = format!(
        "[member]\nname = \"{MEMBER}\"\nid = {MEMBER_ID}\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [[module]]\ninstance = \"svc\"\nkind = \"probe\"\nconfig = \"svc.toml\"\nscopes = [\"pseudo\"]\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core_toml).unwrap();
    let cfg = config::load(&path).unwrap();
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(MEMBER_ID));
    let (mesh, gate) = gated(mesh);
    let mut registry = Registry::new();
    registry.register("probe", probe);
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    let core = Core::start(cfg, mesh, registry, services);
    let long = Duration::from_secs(30);
    until("loaded", long, || ctx_of(&svc).is_some()).await;
    fake.link();
    until("ready", long, || {
        events(&svc).iter().any(|e| matches!(e, NetEvent::Ready))
    })
    .await;
    fake.push_live(network(), vec![]);
    let ctx = ctx_of(&svc).unwrap();
    until("network config", long, || ctx.snapshot().network.is_some()).await;

    ctx.spawn_users((0..40).map(user).collect()).unwrap();
    until("landed", long, || landed(&svc).len() == 40).await;
    let sessions: Vec<SessionId> = landed(&svc).into_iter().collect();
    let last = sessions[39];

    gate.send_replace(false);
    ctx.quit_users(sessions.clone(), "bye").unwrap();
    for _ in 0..100 {
        ctx.quit_user(last, "again").unwrap();
    }
    // Let the actor take every request.
    let status = tokio::time::timeout(Duration::from_secs(5), core.status()).await;
    assert!(status.is_ok(), "the actor does not answer");

    gate.send_replace(true);
    until("every quit submitted", long, || {
        let q = quits(&fake);
        sessions.iter().all(|s| q.contains_key(s))
    })
    .await;
    // Room for any late duplicate to show.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut per_session: BTreeMap<SessionId, usize> = BTreeMap::new();
    for (_, a) in fake.submitted() {
        if let Action::Quit { session, .. } = a {
            *per_session.entry(session).or_default() += 1;
        }
    }
    assert_eq!(per_session[&last], 1, "{per_session:?}");
    assert!(
        sessions.iter().all(|s| per_session[s] == 1),
        "{per_session:?}"
    );
}
