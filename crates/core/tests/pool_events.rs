//! Pool events survive a module's full inbox: a module with a tiny inbox and 500 pool users, whose landings and link
//! loss do not fit it, falls behind, is resynced with its pool, and ends with the pool the core holds.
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
use rustworld_mesh::fake::FakeMesh;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{ServerId, SessionId, State};
use tokio::time::Instant;

#[derive(Default)]
struct Sink {
    ctx: Option<Ctx>,
    events: Vec<NetEvent>,
    /// The module's view of its pool, folded from its pool events: tag → session.
    pool: BTreeMap<u64, SessionId>,
    /// `PoolEvent::Resync`s received.
    resyncs: usize,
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

/// The module's view of its pool: its sessions.
fn view(tag: &str) -> BTreeSet<SessionId> {
    SINKS
        .lock()
        .unwrap()
        .get(tag)
        .map(|s| s.pool.values().copied().collect())
        .unwrap_or_default()
}

fn resyncs(tag: &str) -> usize {
    SINKS.lock().unwrap().get(tag).map_or(0, |s| s.resyncs)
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
            let mut sinks = SINKS.lock().unwrap();
            let sink = sinks.entry(self.tag.clone()).or_default();
            match &d.event {
                NetEvent::PoolUser(PoolEvent::Landed { tag, session }) => {
                    sink.pool.insert(*tag, *session);
                }
                NetEvent::PoolUser(
                    PoolEvent::Gone { tag, .. } | PoolEvent::Refused { tag, .. },
                ) => {
                    sink.pool.remove(tag);
                }
                NetEvent::PoolUser(PoolEvent::Resync { landed, .. }) => {
                    sink.pool = landed.iter().copied().collect();
                    sink.resyncs += 1;
                }
                _ => {}
            }
            sink.events.push(d.event);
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
/// The pool's size, well past the module's inbox.
const USERS: u64 = 500;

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
        .netconfig(netconfig(4000))
        .user(1, "Oper", "o", "oper.test", "10.0.0.1")
        .build()
}

/// Polls `f` every 5 ms until it holds; panics after 30 s.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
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

/// 500 landings and then a link loss into an inbox of 8: the module falls behind and is resynced with its pool,
/// and its view ends as the core's every time: all 500 users, then none.
#[tokio::test]
async fn a_module_with_a_tiny_inbox_keeps_its_pool_view_consistent() {
    let svc = unique("svc");
    let dir = std::env::temp_dir().join(unique("rw-pool-events"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("svc.toml"), format!("tag = \"{svc}\"\n")).unwrap();
    let core_toml = format!(
        "[member]\nname = \"{MEMBER}\"\nid = {MEMBER_ID}\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n\
         [[module]]\ninstance = \"svc\"\nkind = \"probe\"\nconfig = \"svc.toml\"\nscopes = [\"pseudo\"]\ninbox = 8\n"
    );
    let path = dir.join("rustworld.toml");
    std::fs::write(&path, core_toml).unwrap();
    let cfg = config::load(&path).unwrap();
    let (mesh, fake) = FakeMesh::new(MEMBER, ServerId(MEMBER_ID));
    let mut registry = Registry::new();
    registry.register("probe", probe);
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    let _core = Core::start(cfg, mesh, registry, services);
    until("loaded", || ctx_of(&svc).is_some()).await;
    fake.link();
    until("ready", || {
        events(&svc).iter().any(|e| matches!(e, NetEvent::Ready))
    })
    .await;
    fake.push_live(network(), vec![]);
    let ctx = ctx_of(&svc).unwrap();
    until("network config", || ctx.snapshot().network.is_some()).await;

    ctx.spawn_users((0..USERS).map(user).collect()).unwrap();
    until("every user landed", || {
        ctx.pool_users().len() as u64 == USERS
    })
    .await;
    until("the module's view holds them all", || {
        view(&svc) == ctx.pool_users().into_iter().collect::<BTreeSet<_>>()
    })
    .await;
    assert!(resyncs(&svc) > 0, "the inbox never overflowed");

    let before = resyncs(&svc);
    fake.lose("netsplit");
    until("the module's view is empty", || view(&svc).is_empty()).await;
    assert!(ctx.pool_users().is_empty());
    assert!(resyncs(&svc) > before, "the link loss fit the inbox");
    until("the module heard of the link loss", || {
        events(&svc)
            .iter()
            .rev()
            .find(|e| matches!(e, NetEvent::Ready | NetEvent::LinkLost { .. }))
            .is_some_and(|e| matches!(e, NetEvent::LinkLost { .. }))
    })
    .await;
}
