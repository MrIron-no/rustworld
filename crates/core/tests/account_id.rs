//! `Ctx::account_id` through the core and the fake mesh: a client logged in, the policy backend's answer, and the
//! channel service's `XQUERY ISUSER` when the backend is unavailable, closed with `XQueryDone` once answered.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use rustworld_core::actor::{Core, CoreHandle, Services};
use rustworld_core::config;
use rustworld_core::{
    BoxFuture, Ctx, Delivery, LookupError, Manifest, Module, ModuleError, NetEvent, Registry,
    Scope, Subscription,
};
use rustworld_mesh::fake::{FakeControl, FakeMesh, NO_POLICY_BACKEND};
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{AccountLookupResult, Action, ServerId};
use tokio::time::Instant;

const X: &str = "channels.undernet.org";

/// Each probe's `Ctx` and whether it saw `Ready`, by tag.
static CTXS: LazyLock<Mutex<BTreeMap<String, (Ctx, bool)>>> = LazyLock::new(Default::default);
static UNIQUE: AtomicU64 = AtomicU64::new(0);

struct Probe {
    tag: String,
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest {
            subscription: Subscription::all(),
            scopes: [Scope::AccountLookup, Scope::QueryXquery].into(),
            ..Manifest::default()
        }
    }

    fn init<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            CTXS.lock()
                .unwrap()
                .insert(self.tag.clone(), (ctx.clone(), false));
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        d: Delivery,
    ) -> BoxFuture<'a, Result<(), ModuleError>> {
        Box::pin(async move {
            if matches!(d.event, NetEvent::Ready)
                && let Some(entry) = CTXS.lock().unwrap().get_mut(&self.tag)
            {
                entry.1 = true;
            }
            Ok(())
        })
    }
}

/// Starts a core with a probe on a fake mesh, `[member]` extended by `member_extra`, links it with `state` and waits
/// for `Ready`; returns the core, the fake and the probe's `Ctx`.
async fn start(member_extra: &str, state: rustworld_mesh::State) -> (CoreHandle, FakeControl, Ctx) {
    let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
    let tag = format!("probe-{}-{n}", std::process::id());
    let dir: PathBuf = std::env::temp_dir().join(format!("rw-account-id-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("probe.toml"), format!("tag = \"{tag}\"\n")).unwrap();
    let path = dir.join("rustworld.toml");
    std::fs::write(
        &path,
        format!(
            "[member]\nname = \"rw.test\"\nid = 7\ncert = \"c\"\nkey = \"k\"\nnetwork_config = \"n\"\n{member_extra}\n\
             [[module]]\ninstance = \"probe\"\nkind = \"probe\"\nconfig = \"probe.toml\"\n"
        ),
    )
    .unwrap();
    let cfg = config::load(&path).unwrap();
    let (mesh, fake) = FakeMesh::new("rw.test", ServerId(7));
    let mut registry = Registry::new();
    registry.register("probe", |raw: &toml::Table| {
        let tag = raw["tag"].as_str().unwrap_or_default().to_owned();
        Ok(Box::new(Probe { tag }) as Box<dyn Module>)
    });
    let services = Services {
        config_path: Some(path),
        ..Services::default()
    };
    let core = Core::start(cfg, mesh, registry, services);
    fake.snapshot(state);
    fake.link();
    until("ready", || {
        CTXS.lock()
            .unwrap()
            .get(&tag)
            .is_some_and(|(_, ready)| *ready)
    })
    .await;
    let ctx = CTXS.lock().unwrap()[&tag].0.clone();
    (core, fake, ctx)
}

async fn with_x() -> (CoreHandle, FakeControl, Ctx) {
    start(
        &format!("channel_service = \"{X}\""),
        rustworld_mesh::State::new(),
    )
    .await
}

/// Polls `f` every 5 ms until it holds; panics after 10 s.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The questions the fake was asked, in order.
fn asked(fake: &FakeControl) -> Vec<Action> {
    fake.submitted()
        .into_iter()
        .map(|(_, a)| a)
        .filter(|a| matches!(a, Action::AccountLookup { .. } | Action::XQuery { .. }))
        .collect()
}

#[tokio::test]
async fn a_client_logged_in_gives_the_id() {
    let state = StateBuilder::new()
        .user(0x20, "alice", "a", "h", "10.0.0.1")
        .account(0x20, "Alice", 42, 0)
        .build();
    let (_core, fake, ctx) = start("", state).await;
    assert_eq!(ctx.account_id("alice").await, Ok(42));
    assert!(asked(&fake).is_empty());
}

#[tokio::test]
async fn the_policy_backend_answers() {
    let (_core, fake, ctx) = with_x().await;
    fake.script_account(
        "alice",
        Some(AccountLookupResult::Found {
            name: "Alice".into(),
            id: 7,
        }),
    );
    fake.script_account("bob", Some(AccountLookupResult::NotFound));
    assert_eq!(ctx.account_id("ALICE").await, Ok(7));
    assert_eq!(ctx.account_id("bob").await, Err(LookupError::NotFound));
    assert_eq!(
        asked(&fake),
        [
            Action::AccountLookup {
                name: "ALICE".into()
            },
            Action::AccountLookup { name: "bob".into() },
        ]
    );
}

#[tokio::test]
async fn an_unavailable_backend_falls_back_to_the_channel_service() {
    let (_core, fake, ctx) = with_x().await;
    fake.script_xquery(
        X,
        "ISUSER +alice",
        vec!["ISUSER YES Alice:42:0".into(), "ISUSER EOL".into()],
    );
    fake.script_xquery(
        X,
        "ISUSER +bob",
        vec!["ISUSER NO +bob".into(), "ISUSER EOL".into()],
    );
    assert_eq!(ctx.account_id("alice").await, Ok(42));
    assert_eq!(ctx.account_id("bob").await, Err(LookupError::NotFound));
    let xqueries: Vec<_> = fake
        .submitted()
        .into_iter()
        .filter(|(_, a)| matches!(a, Action::XQuery { .. }))
        .collect();
    let [
        (
            alice,
            Action::XQuery {
                target,
                routing,
                query,
            },
        ),
        (bob, _),
    ] = xqueries.as_slice()
    else {
        panic!("{xqueries:?}");
    };
    assert_eq!((target.as_str(), query.as_str()), (X, "ISUSER +alice"));
    assert_eq!(routing, &format!("rw{}", alice.0));
    // Both answered: the core closes them once their askers are gone.
    until("both XQUERYs closed", || {
        let done = fake.xqueries_done();
        done.contains(alice) && done.contains(bob)
    })
    .await;
}

#[tokio::test]
async fn without_a_channel_service_the_lookup_is_unavailable() {
    let (_core, fake, ctx) = start("", rustworld_mesh::State::new()).await;
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(format!(
            "policy backend: {NO_POLICY_BACKEND}; channel service: none configured"
        )))
    );
    assert_eq!(asked(&fake).len(), 1);
}

#[tokio::test]
async fn a_channel_service_that_cannot_answer_is_unavailable() {
    let (_core, fake, ctx) = with_x().await;
    // No script for the server: ircu3 does not know it.
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(format!(
            "policy backend: {NO_POLICY_BACKEND}; channel service: no such server: {X}"
        )))
    );
    fake.fail_xqueries(X, "Server not online");
    assert_eq!(
        ctx.account_id("alice").await,
        Err(LookupError::Unavailable(format!(
            "policy backend: {NO_POLICY_BACKEND}; channel service: Server not online"
        )))
    );
}
